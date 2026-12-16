use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::Context;
use askama::Template;
use beancount_core::{Account, AccountType, Amount, Posting, Transaction};
use beancount_render::{BasicRenderer, Renderer};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::Date;

use crate::{
    cli::{print_header, NumberValidator, YamlValidator},
    client::Client,
    completion::PrefixAutocomplete,
    config::Config,
    date::DateString,
    id::Id,
    latex::{compile_latex, Asset, Latex},
    me::Me,
    payment_terms::{compute_due_date, PaymentTerms},
    price::PriceUSD,
    project::Project,
    storage::{find_client, find_project, get_beancount_dir, get_invoices_dir, get_pdfs_dir},
};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LineItem {
    pub description: String,
    pub quantity: f32,
    pub unit_price: PriceUSD,
}

impl LineItem {
    pub fn create_from_user_input() -> anyhow::Result<Option<Self>> {
        let maybe_description = inquire::Text::new("Line item:")
            .prompt_skippable()
            .context("reading line item from user input")?
            // Convert Some("") to None
            .filter(|line| !line.is_empty());

        if let Some(description) = maybe_description {
            let quantity = inquire::CustomType::<f32>::new("Quantity:")
                .prompt()
                .context("reading quantity from user input")?;
            let unit_price = inquire::CustomType::<PriceUSD>::new("Unit Price:")
                .prompt()
                .context("reading unit price from user input")?;

            let line_item = LineItem {
                description,
                quantity,
                unit_price,
            };

            Ok(Some(line_item))
        } else {
            Ok(None)
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Invoice {
    pub number: u32,
    pub project_ref: Id,
    pub date: DateString,
    pub due_date: DateString,
    pub items: Vec<LineItem>,
    pub conditions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voided: Option<DateString>,
}

/// Paths of the files produced by voiding an invoice.
#[derive(Clone, Debug)]
pub struct VoidOutput {
    pub pdf: PathBuf,
    pub beancount: PathBuf,
}

impl Invoice {
    pub fn list(config: &Config) -> anyhow::Result<Vec<u32>> {
        let invoices_dir = get_invoices_dir(config).context("getting invoices directory")?;

        let invoice_numbers: Vec<u32> = invoices_dir
            .read_dir()
            .context("listing invoice files")?
            .filter_map(|entry_res| {
                let entry = entry_res.ok()?;
                let path = entry.path();
                let stem = path.file_stem()?.to_string_lossy();
                let number = u32::from_str_radix(&stem, 10).ok()?;

                Some(number)
            })
            .collect();

        Ok(invoice_numbers)
    }

    /// Check whether an invoice with the given number already exists.
    pub fn exists(number: u32, config: &Config) -> anyhow::Result<bool> {
        Self::list(config).map(|numbers| numbers.contains(&number))
    }

    pub fn load_from_path(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let file = File::open(path.as_ref()).context("reading invoice file")?;
        let invoice: Invoice = serde_yaml::from_reader(file).context("parsing invoice yaml")?;

        Ok(invoice)
    }

    pub fn load(number: u32, config: &Config) -> anyhow::Result<Self> {
        let invoices_dir = get_invoices_dir(config).context("getting invoices directory")?;
        let filename = format!("{}.yaml", number);
        let path = invoices_dir.join(filename);
        let invoice = Invoice::load_from_path(path).context("loading invoice from file")?;

        Ok(invoice)
    }

    pub fn get_next_number(config: &Config) -> anyhow::Result<u32> {
        let existing_numbers = Self::list(config).context("listing invoices")?;
        let max = existing_numbers.iter().fold(0, |acc, &el| acc.max(el));
        let next = max + 1;

        Ok(next)
    }

    pub fn is_voided(&self) -> bool {
        self.voided.is_some()
    }

    pub fn ensure_editable(&self) -> anyhow::Result<()> {
        if self.is_voided() {
            anyhow::bail!("invoice {} is voided and cannot be edited", self.number);
        }
        Ok(())
    }

    /// Refuse to proceed if a receipt exists for this invoice.
    pub fn ensure_no_receipt(&self, receipt_nums: &[u32]) -> anyhow::Result<()> {
        if receipt_nums.contains(&self.number) {
            anyhow::bail!(
                "invoice {} already has a receipt; paid invoices cannot be voided",
                self.number
            );
        }
        Ok(())
    }

    /// Check an edited invoice before saving: it must not itself be voided,
    /// and if its number changed it must not overwrite an existing voided invoice.
    pub fn ensure_edit_allowed(
        edited: &Invoice,
        original_number: u32,
        existing_at_new_number: Option<&Invoice>,
    ) -> anyhow::Result<()> {
        edited.ensure_editable()?;
        if edited.number != original_number {
            if let Some(existing) = existing_at_new_number {
                existing.ensure_editable()?;
            }
        }
        Ok(())
    }

    pub fn void(&mut self, date: DateString) -> anyhow::Result<()> {
        if let Some(existing) = &self.voided {
            anyhow::bail!("invoice {} was already voided on {}", self.number, existing);
        }
        let invoice_date: time::Date = self
            .date
            .clone()
            .try_into()
            .context("parsing invoice date")?;
        let void_date: time::Date = date.clone().try_into().context("parsing void date")?;
        if void_date < invoice_date {
            anyhow::bail!("void date {} is before invoice date {}", date, self.date);
        }
        self.voided = Some(date);
        Ok(())
    }

    /// Void this invoice: render the VOID PDF, write the reversing beancount
    /// entry, and only then save the YAML, so a failure leaves the invoice
    /// unvoided and retryable.
    pub fn apply_void(
        mut self,
        date: DateString,
        config: &Config,
        show_tex: bool,
    ) -> anyhow::Result<VoidOutput> {
        self.void(date)?;

        let full_invoice = self
            .clone()
            .collect(config)
            .context("collecting all invoice information")?;
        let pdf = full_invoice
            .save_pdf(config, show_tex)
            .context("saving void invoice PDF")?;
        let beancount = full_invoice
            .save_void_beancount(config)
            .context("saving void beancount file")?;

        self.save(config).context("saving voided invoice yaml")?;

        Ok(VoidOutput { pdf, beancount })
    }

    pub fn edit_yaml(&self) -> anyhow::Result<Self> {
        let yaml = serde_yaml::to_string(&self).context("serializing invoice")?;

        // TODO: Show as markdown code block via termimad
        print_header("Final YAML");
        println!("{}", yaml);

        let yaml_validator = YamlValidator::<Invoice>::new();

        let edited = inquire::Editor::new("Edit...")
            .with_predefined_text(&yaml)
            .with_validator(yaml_validator)
            .with_file_extension(".yaml")
            .prompt()?;

        let parsed = serde_yaml::from_str(&edited).context("parsing edited invoice yaml")?;

        Ok(parsed)
    }

    pub fn create_from_user_input(config: &Config) -> anyhow::Result<Self> {
        let required_validator = inquire::validator::ValueRequiredValidator::default();
        let number_validator = NumberValidator::new();

        let next_number = Self::get_next_number(config).context("getting next invoice number")?;

        let invoice_number: u32 = inquire::Text::new("Invoice number:")
            .with_initial_value(&next_number.to_string())
            .with_validator(required_validator.clone())
            .with_validator(number_validator)
            .prompt()
            .context("reading invoice number from user input")?
            .parse()
            .context("parsing invoice number")?;

        let invoice = if Self::exists(invoice_number, config)? {
            // Load invoice if number already exists
            let existing = Self::load(invoice_number, config)?;
            existing.ensure_editable()?;
            existing
        } else {
            // Otherwise, create from scratch
            print_header(&format!("Create invoice {}", invoice_number));

            let project_name = Project::get_or_create_from_user_input(config)
                .context("getting or creating project")?;

            let project = find_project(&project_name, config).context("finding project")?;

            let chrono_date = inquire::DateSelect::new("Invoice date:")
                .prompt()
                .context("reading invoice date from user input")?;
            // Convert `chrono::Date` to `time::Date`.
            let invoice_date_string = DateString::try_new(chrono_date.to_string())
                .context("parsing invoice DateString from user input")?;
            let invoice_date: Date = invoice_date_string
                .clone()
                .try_into()
                .context("parsing invoice Date from user input")?;

            let payment_terms = match &project.payment_terms {
                Some(terms) => terms.clone(),
                None => PaymentTerms::prompt_from_user()
                    .context("reading payment terms from user input")?,
            };

            let due_date = compute_due_date(invoice_date, &payment_terms);
            let due_date_string =
                DateString::try_from(due_date).context("converting due date to DateString")?;

            let mut items = Vec::new();

            while let Some(item) =
                LineItem::create_from_user_input().context("creating line item from user input")?
            {
                items.push(item);
            }

            let conditions = inquire::Text::new("Terms and conditions:")
                .with_placeholder("Please be nice and pay me on time.")
                .prompt_skippable()
                .context("reading conditions from user input")?
                // Convert Some("") to None
                .filter(|line| !line.is_empty());

            Invoice {
                number: invoice_number,
                project_ref: project_name,
                date: invoice_date_string,
                due_date: due_date_string,
                items,
                conditions,
                voided: None,
            }
        };

        let edited = invoice.edit_yaml().context("editing invoice yaml")?;

        let existing_at_new_number =
            if edited.number != invoice_number && Self::exists(edited.number, config)? {
                Some(Self::load(edited.number, config)?)
            } else {
                None
            };
        Self::ensure_edit_allowed(&edited, invoice_number, existing_at_new_number.as_ref())?;

        Ok(edited)
    }

    pub fn filename(&self) -> String {
        format!("{}.yaml", self.number)
    }

    pub fn save(&self, config: &Config) -> anyhow::Result<()> {
        let projects_dir = get_invoices_dir(config).context("getting invoices directory")?;
        let path = projects_dir.join(self.filename());
        let file = File::create(path).context("opening invoice output file")?;

        serde_yaml::to_writer(file, self).context("serializing invoice yaml")?;

        Ok(())
    }

    pub fn collect(self, config: &Config) -> anyhow::Result<FullInvoice> {
        let project = find_project(&self.project_ref, config).context("finding project")?;
        let client = find_client(&project.client_ref, config).context("finding client")?;

        let full_invoice = FullInvoice {
            me: config.me.clone(),
            invoice: self,
            project,
            client,
        };
        Ok(full_invoice)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, Template)]
#[serde(deny_unknown_fields)]
#[template(path = "invoice.tex")]
pub struct FullInvoice {
    pub me: Me,
    pub invoice: Invoice,
    pub project: Project,
    pub client: Client,
}

impl FullInvoice {
    pub fn filename(&self) -> String {
        let name_no_whitespace = self.me.name.split_whitespace().collect::<Vec<_>>().join("");

        let suffix = if self.invoice.is_voided() {
            "_VOID"
        } else {
            ""
        };

        format!(
            "Invoice_{}_{}{}.pdf",
            name_no_whitespace, self.invoice.number, suffix
        )
    }

    fn render_pdf(&self, pdf_output_path: impl AsRef<Path>, show_tex: bool) -> anyhow::Result<()> {
        let rendered_tex = Template::render(self).context("rendering invoice template")?;

        if show_tex {
            println!("Final LaTeX:\n\n{}", &rendered_tex);
        }

        let invoice_class = Asset {
            data: include_bytes!("../assets/CSMinimalInvoice.cls").to_vec(),
            filename: "CSMinimalInvoice.cls".to_owned(),
        };
        let assets = &[invoice_class];
        compile_latex(&rendered_tex, pdf_output_path.as_ref(), assets)
            .context("compiling invoice LaTeX to PDF")?;

        Ok(())
    }

    pub fn save_pdf(&self, config: &Config, show_tex: bool) -> anyhow::Result<PathBuf> {
        let pdfs_dir = get_pdfs_dir(config).context("getting PDF directory")?;
        let path = pdfs_dir.join(self.filename());

        self.render_pdf(&path, show_tex)
            .context("generating invoice PDF")?;

        Ok(path)
    }

    fn build_transaction(&self, reverse: bool) -> anyhow::Result<Transaction<'_>> {
        let total_cost: f32 = self
            .invoice
            .items
            .iter()
            .map(|item| item.quantity * item.unit_price.as_f32())
            .sum();
        // TODO: proper decimal math
        let total_cost_str = format!("{:.2}", total_cost);
        let mut total_cost_decimal = Decimal::from_str_exact(&total_cost_str)?;

        let (date, narration) = if reverse {
            let voided = self
                .invoice
                .voided
                .as_ref()
                .context("invoice has not been voided")?;
            total_cost_decimal = -total_cost_decimal;
            (
                voided.to_beancount(),
                format!(
                    "VOID Invoice #{} - {}",
                    self.invoice.number, self.project.name
                ),
            )
        } else {
            (
                self.invoice.date.to_beancount(),
                format!("Invoice #{} - {}", self.invoice.number, self.project.name),
            )
        };
        let account_name: String = self
            .client
            .name
            .to_string()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect();
        let src_account = Account::builder()
            .ty(AccountType::Income)
            .parts([account_name.into()].to_vec())
            .build();
        let dst_account = Account::builder()
            .ty(AccountType::Assets)
            .parts(["AccountsReceivable".into()].to_vec())
            .build();
        let amount = Amount::builder()
            .num(total_cost_decimal)
            .currency("USD".into())
            .build();
        let src_posting = Posting::builder()
            .account(src_account)
            .units(amount.clone().into())
            .build();
        let dst_posting = Posting::builder()
            .account(dst_account)
            .units(amount.into())
            .build();
        let txn = Transaction::builder()
            .date(date)
            .postings([src_posting, dst_posting].to_vec())
            .narration(narration.into())
            .build();

        Ok(txn)
    }

    fn write_beancount_to<W: Write>(&self, writer: &mut W) -> anyhow::Result<()> {
        let txn = self.build_transaction(false)?;
        BasicRenderer::new().render(&txn, writer)?;

        Ok(())
    }

    fn write_void_beancount_to<W: Write>(&self, writer: &mut W) -> anyhow::Result<()> {
        let txn = self.build_transaction(true)?;
        BasicRenderer::new().render(&txn, writer)?;

        Ok(())
    }

    pub fn write_void_beancount_to_string(&self) -> anyhow::Result<String> {
        let mut buf = Vec::<u8>::new();
        self.write_void_beancount_to(&mut buf)?;

        Ok(String::from_utf8(buf)?)
    }

    pub fn save_void_beancount(&self, config: &Config) -> anyhow::Result<PathBuf> {
        let beancount_dir = get_beancount_dir(config).context("getting beancount directory")?;
        let filename = format!("Invoice_{}_void.beancount", self.invoice.number);
        let out_path = beancount_dir.join(&filename);
        // Render before creating the file so a failure leaves nothing behind.
        let contents = self.write_void_beancount_to_string()?;
        std::fs::write(&out_path, contents)?;

        Ok(out_path)
    }

    pub fn write_beancount_to_string(&self) -> anyhow::Result<String> {
        let mut buf = Vec::<u8>::new();
        self.write_beancount_to(&mut buf)?;
        let string = String::from_utf8(buf)?;

        Ok(string)
    }

    pub fn save_beancount(&self, config: &Config) -> anyhow::Result<PathBuf> {
        let beancount_dir = get_beancount_dir(config).context("getting beancount directory")?;
        let filename = format!("Invoice_{}.beancount", self.invoice.number);
        let out_path = beancount_dir.join(&filename);
        let mut out_file = File::create(&out_path)?;

        self.write_beancount_to(&mut out_file)?;

        Ok(out_path)
    }
}

#[derive(Clone, Debug)]
pub struct ClientAutocomplete {
    client_names: Vec<String>,
    lowercase_names: Vec<String>,
}

impl ClientAutocomplete {
    pub fn new(client_ids: Vec<Id>) -> Self {
        let client_names: Vec<String> = client_ids.into_iter().map(Into::into).collect();

        let lowercase_names = client_names.iter().map(|s| s.to_lowercase()).collect();

        Self {
            client_names,
            lowercase_names,
        }
    }
}

impl PrefixAutocomplete for ClientAutocomplete {
    fn get_options(&self) -> &[String] {
        &self.client_names
    }

    fn get_lowercase_options(&self) -> &[String] {
        &self.lowercase_names
    }
}

#[cfg(test)]
mod test {
    use std::{borrow::Cow, str::FromStr};

    use crate::{
        address::MailingAddress,
        client::Client,
        contact::ContactInfo,
        date::DateString,
        id::Id,
        me::{Me, PaymentMethod},
        price::PriceUSD,
        project::Project,
    };

    use super::{FullInvoice, Invoice, LineItem};

    use beancount_core::{Account, AccountType, Amount, Directive, Ledger, Posting, Transaction};
    use rust_decimal::Decimal;
    use time::macros::date;

    fn voidable_invoice() -> Invoice {
        Invoice {
            number: 5,
            project_ref: Id::new("Manhattan".to_owned()),
            date: date!(2023 - 02 - 17).try_into().unwrap(),
            due_date: date!(2023 - 02 - 24).try_into().unwrap(),
            items: Vec::new(),
            conditions: None,
            voided: None,
        }
    }

    #[test]
    fn test_deserialize_without_voided() -> anyhow::Result<()> {
        let yaml = "number: 5\nproject_ref: Manhattan\ndate: 2023-02-17\ndue_date: 2023-02-24\nitems: []\n";
        let actual: Invoice = serde_yaml::from_str(yaml)?;
        assert_eq!(actual.voided, None);
        Ok(())
    }

    #[test]
    fn test_serialize_voided() -> anyhow::Result<()> {
        let mut invoice = voidable_invoice();
        invoice.void(date!(2023 - 03 - 01).try_into()?)?;
        let yaml = serde_yaml::to_string(&invoice)?;
        assert!(yaml.ends_with("voided: 2023-03-01\n"), "{yaml}");
        let reparsed: Invoice = serde_yaml::from_str(&yaml)?;
        assert_eq!(reparsed, invoice);
        Ok(())
    }

    #[test]
    fn test_void_twice_errors() -> anyhow::Result<()> {
        let mut invoice = voidable_invoice();
        let first: DateString = date!(2023 - 03 - 01).try_into()?;
        invoice.void(first.clone())?;
        assert!(invoice.void(date!(2023 - 03 - 05).try_into()?).is_err());
        assert_eq!(invoice.voided, Some(first));
        Ok(())
    }

    #[test]
    fn test_void_before_invoice_date_errors() -> anyhow::Result<()> {
        let mut invoice = voidable_invoice();
        assert!(invoice.void(date!(2023 - 02 - 01).try_into()?).is_err());
        assert_eq!(invoice.voided, None);
        assert!(!invoice.is_voided());
        Ok(())
    }

    #[test]
    fn test_void_same_day_ok() -> anyhow::Result<()> {
        let mut invoice = voidable_invoice();
        invoice.void(date!(2023 - 02 - 17).try_into()?)?;
        assert!(invoice.is_voided());
        Ok(())
    }

    #[test]
    fn test_ensure_no_receipt() {
        let invoice = voidable_invoice();
        assert!(invoice.ensure_no_receipt(&[1, 2]).is_ok());
        let err = invoice.ensure_no_receipt(&[1, 5]).unwrap_err();
        assert!(err.to_string().contains("already has a receipt"));
    }

    #[test]
    fn test_ensure_edit_allowed() -> anyhow::Result<()> {
        let open = voidable_invoice();
        let mut voided = voidable_invoice();
        voided.void(date!(2023 - 02 - 20).try_into()?)?;

        // Plain edit of an open invoice.
        assert!(Invoice::ensure_edit_allowed(&open, 5, None).is_ok());
        // Editor added `voided:`.
        assert!(Invoice::ensure_edit_allowed(&voided, 5, None).is_err());
        // Renumbered onto a voided invoice.
        let mut renumbered = voidable_invoice();
        renumbered.number = 6;
        assert!(Invoice::ensure_edit_allowed(&renumbered, 5, Some(&voided)).is_err());
        // Renumbered onto an open invoice is allowed (pre-existing behavior).
        assert!(Invoice::ensure_edit_allowed(&renumbered, 5, Some(&open)).is_ok());
        Ok(())
    }

    #[test]
    fn test_ensure_editable_rejects_voided() -> anyhow::Result<()> {
        let mut invoice = voidable_invoice();
        assert!(invoice.ensure_editable().is_ok());
        invoice.void(date!(2023 - 03 - 01).try_into()?)?;
        assert!(invoice.ensure_editable().is_err());
        Ok(())
    }

    #[test]
    fn test_serialize_invoice() -> anyhow::Result<()> {
        let invoice = Invoice {
            number: 5,
            project_ref: Id::new("Manhattan".to_owned()),
            date: date!(2023 - 02 - 17).try_into()?,
            due_date: date!(2023 - 02 - 24).try_into()?,
            items: Vec::new(),
            conditions: None,
            voided: None,
        };

        let expected = r#"number: 5
project_ref: Manhattan
date: 2023-02-17
due_date: 2023-02-24
items: []
conditions: null
"#;

        let actual = serde_yaml::to_string(&invoice)?;

        assert_eq!(actual, expected);

        Ok(())
    }

    #[test]
    fn test_deserialize_invoice() -> anyhow::Result<()> {
        let yaml = r#"number: 5
project_ref: Manhattan
date: 2023-02-17
due_date: 2023-02-24
items: []
"#;
        let expected = Invoice {
            number: 5,
            project_ref: Id::new("Manhattan".to_owned()),
            date: date!(2023 - 02 - 17).try_into()?,
            due_date: date!(2023 - 02 - 24).try_into()?,
            items: Vec::new(),
            conditions: None,
            voided: None,
        };

        let actual: Invoice = serde_yaml::from_str(yaml)?;

        assert_eq!(actual, expected);

        Ok(())
    }

    fn create_full_test_invoice() -> FullInvoice {
        FullInvoice {
            me: Me {
                name: "Test User".to_owned(),
                address: MailingAddress {
                    addr1: "123 Test Street".to_owned(),
                    addr2: None,
                    addr3: None,
                    city: "Twin Falls".to_owned(),
                    state: "Idaho".to_owned(),
                    zip: "12345".to_owned(),
                },
                contact: ContactInfo {
                    email: "test@example.com".to_owned(),
                    phone: "(123) 456-7890".to_owned(),
                },
                payment: [PaymentMethod {
                    name: "PayPal".to_owned(),
                    display_text: None,
                    url: None,
                }]
                .to_vec(),
            },
            invoice: Invoice {
                number: 17,
                project_ref: "Test Project #1".to_owned().into(),
                date: DateString::try_new("2023-01-07".to_owned()).unwrap(),
                due_date: DateString::try_new("2023-01-21".to_owned()).unwrap(),
                items: [
                    LineItem {
                        description: "Test the first thing".to_owned(),
                        quantity: 1.0,
                        unit_price: PriceUSD::from_str("10.3").unwrap(),
                    },
                    LineItem {
                        description: "Test the second thing".to_owned(),
                        quantity: 2.0,
                        unit_price: PriceUSD::from_str("9.6").unwrap(),
                    },
                ]
                .to_vec(),
                conditions: None,
                voided: None,
            },
            project: Project {
                name: "Test Project #1".to_owned().into(),
                description: "A great project for testing".to_owned(),
                client_ref: "Test Client #1".to_owned().into(),
                payment_terms: None,
            },
            client: Client {
                name: "Test Client #1".to_owned().into(),
                address: MailingAddress {
                    addr1: "124 Test Avenue".to_owned(),
                    addr2: None,
                    addr3: None,
                    city: "New York".to_owned(),
                    state: "New York".to_owned(),
                    zip: "54321".to_owned(),
                },
                contact: ContactInfo {
                    email: "client@example.com".to_owned(),
                    phone: "(321) 654-0987".to_owned(),
                },
            },
        }
    }

    #[test]
    fn test_write_beancount() -> anyhow::Result<()> {
        let full_invoice = create_full_test_invoice();

        let beancount_string = full_invoice.write_beancount_to_string()?;

        let ledger = beancount_parser::parse(&beancount_string)?;

        let date = beancount_core::Date::from_str_unchecked("2023-01-07");
        let src_account = Account::builder()
            .ty(AccountType::Income)
            .parts([Cow::Borrowed("TestClient1")].to_vec())
            .build();
        let dst_account = Account::builder()
            .ty(AccountType::Assets)
            .parts([Cow::Borrowed("AccountsReceivable")].to_vec())
            .build();
        let amount = Amount::builder()
            .num(Decimal::from_str_exact("29.50").unwrap())
            .currency("USD".into())
            .build();
        let src_posting = Posting::builder()
            .account(src_account)
            .units(amount.clone().into())
            .build();
        let dst_posting = Posting::builder()
            .account(dst_account)
            .units(amount.into())
            .build();
        let txn = Transaction::builder()
            .date(date)
            .postings([src_posting, dst_posting].to_vec())
            .narration("Invoice #17 - Test Project #1".into())
            .source(Some(
                r#"2023-01-07 * "Invoice #17 - Test Project #1"
	Income:TestClient1	29.50 USD
	Assets:AccountsReceivable	29.50 USD
"#,
            ))
            .build();

        let directive = Directive::Transaction(txn);
        let expected_ledger = Ledger::builder().directives([directive].to_vec()).build();

        println!("Expected: {:#?}", expected_ledger);
        println!("Actual: {:#?}", ledger);
        println!();

        assert_eq!(expected_ledger, ledger);

        Ok(())
    }

    #[test]
    fn test_filename_void_suffix() -> anyhow::Result<()> {
        let mut full_invoice = create_full_test_invoice();
        assert_eq!(full_invoice.filename(), "Invoice_TestUser_17.pdf");
        full_invoice
            .invoice
            .void(date!(2023 - 02 - 01).try_into().unwrap())?;
        assert_eq!(full_invoice.filename(), "Invoice_TestUser_17_VOID.pdf");
        Ok(())
    }

    #[test]
    fn test_template_has_void_overlay_only_when_voided() -> anyhow::Result<()> {
        use askama::Template;
        let mut full_invoice = create_full_test_invoice();
        let before = Template::render(&full_invoice)?;
        assert!(!before.contains("% VOID-OVERLAY"));
        full_invoice
            .invoice
            .void(date!(2023 - 02 - 01).try_into().unwrap())?;
        let after = Template::render(&full_invoice)?;
        assert!(after.contains("% VOID-OVERLAY"));
        assert!(after.contains("{VOID}"));
        Ok(())
    }

    #[test]
    fn test_void_beancount_reverses_amounts() -> anyhow::Result<()> {
        let mut full_invoice = create_full_test_invoice();
        full_invoice
            .invoice
            .void(DateString::try_new("2023-02-01".to_owned()).unwrap())?;

        let beancount_string = full_invoice.write_void_beancount_to_string()?;

        let ledger = beancount_parser::parse(&beancount_string)?;

        let date = beancount_core::Date::from_str_unchecked("2023-02-01");
        let src_account = Account::builder()
            .ty(AccountType::Income)
            .parts([Cow::Borrowed("TestClient1")].to_vec())
            .build();
        let dst_account = Account::builder()
            .ty(AccountType::Assets)
            .parts([Cow::Borrowed("AccountsReceivable")].to_vec())
            .build();
        let amount = Amount::builder()
            .num(Decimal::from_str_exact("-29.50").unwrap())
            .currency("USD".into())
            .build();
        let src_posting = Posting::builder()
            .account(src_account)
            .units(amount.clone().into())
            .build();
        let dst_posting = Posting::builder()
            .account(dst_account)
            .units(amount.into())
            .build();
        let txn = Transaction::builder()
            .date(date)
            .postings([src_posting, dst_posting].to_vec())
            .narration("VOID Invoice #17 - Test Project #1".into())
            .source(Some(
                r#"2023-02-01 * "VOID Invoice #17 - Test Project #1"
	Income:TestClient1	-29.50 USD
	Assets:AccountsReceivable	-29.50 USD
"#,
            ))
            .build();

        let directive = Directive::Transaction(txn);
        let expected_ledger = Ledger::builder().directives([directive].to_vec()).build();

        assert_eq!(expected_ledger, ledger);

        Ok(())
    }

    #[test]
    fn test_void_beancount_requires_voided() {
        let full_invoice = create_full_test_invoice();

        assert!(full_invoice.write_void_beancount_to_string().is_err());
    }
}
