use std::{
    collections::HashSet,
    fmt::Display,
    fs::File,
    path::{Path, PathBuf},
};

use anyhow::{bail, Context};
use askama::Template;
use serde::{Deserialize, Serialize};

use crate::{
    cli::{print_header, YamlValidator},
    client::Client,
    config::Config,
    date::DateString,
    invoice::Invoice,
    latex::{compile_latex, Asset, Latex},
    me::Me,
    project::Project,
    storage::{find_client, find_invoice, find_project, get_pdfs_dir, get_receipts_dir},
};

struct SelectOption<T> {
    pub value: T,
    pub description: String,
}

impl<T> Display for SelectOption<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.description)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub invoice_num: u32,
    pub date: DateString,
    pub payment_method: String,
}

/// Invoices that can still receive a receipt: not voided and without one.
fn payable_invoices(invoices: Vec<Invoice>, receipt_nums: &HashSet<u32>) -> Vec<Invoice> {
    invoices
        .into_iter()
        .filter(|inv| !inv.is_voided() && !receipt_nums.contains(&inv.number))
        .collect()
}

impl Receipt {
    pub fn list(config: &Config) -> anyhow::Result<Vec<u32>> {
        let receipts_dir = get_receipts_dir(config).context("getting receipts directory")?;

        let receipt_numbers: Vec<u32> = receipts_dir
            .read_dir()
            .context("listing files in receipts directory")?
            .filter_map(|entry_res| {
                let entry = entry_res.ok()?;
                let path = entry.path();
                let stem = path.file_stem()?.to_string_lossy();
                let number = u32::from_str_radix(&stem, 10).ok()?;

                Some(number)
            })
            .collect();

        Ok(receipt_numbers)
    }

    pub fn edit_yaml(&self) -> anyhow::Result<Self> {
        let yaml = serde_yaml::to_string(&self).context("serializing receipt yaml")?;

        // TODO: Show as markdown code block via termimad
        print_header("Final YAML");
        println!("{}", yaml);

        let yaml_validator = YamlValidator::<Receipt>::new();

        let edited = inquire::Editor::new("Edit...")
            .with_predefined_text(&yaml)
            .with_validator(yaml_validator)
            .with_file_extension(".yaml")
            .prompt()
            .context("reading edited receipt yaml from user input")?;

        let parsed = serde_yaml::from_str(&edited).context("deserializing edited receipt yaml")?;

        Ok(parsed)
    }

    pub fn create_from_user_input(config: &Config) -> anyhow::Result<Self> {
        let invoice_nums = Invoice::list(config).context("listing invoices")?;
        let receipt_nums = Receipt::list(config)
            .context("listing receipts")?
            .into_iter()
            .collect::<HashSet<_>>();

        // Silently skip invoices that could not be read.
        let invoices = invoice_nums
            .into_iter()
            .filter_map(|number| Invoice::load(number, config).ok())
            .collect::<Vec<_>>();

        let payable = payable_invoices(invoices, &receipt_nums);

        if payable.is_empty() {
            bail!("No unpaid invoices.");
        }

        let mut invoice_options: Vec<SelectOption<u32>> = payable
            .into_iter()
            .map(|inv| {
                let description = format!(
                    "#{} on {} (due {}) for {}",
                    inv.number, inv.date, inv.due_date, inv.project_ref
                );

                SelectOption {
                    value: inv.number,
                    description,
                }
            })
            .collect();

        invoice_options.sort_by_key(|opt| u32::MAX - opt.value);

        let invoice_choice = inquire::Select::new("Invoice number:", invoice_options)
            .prompt()
            .context("reading invoice number for receipt from user input")?;

        let invoice_num = invoice_choice.value;

        // TODO: Edit receipt if number already exists

        print_header(&format!("Create receipt {}", invoice_num));

        let chrono_date = inquire::DateSelect::new("Receipt date:")
            .prompt()
            .context("reading receipt date from user input")?;
        // Convert `chrono::Date` to `time::Date`.
        let date_string = DateString::try_new(chrono_date.to_string())
            .context("parsing invoice DateString from user input")?;

        let payment_options = config
            .me
            .payment
            .iter()
            .map(|method| method.name.clone())
            .map(|text| SelectOption {
                value: text.clone(),
                description: text,
            })
            .collect();

        let payment_method = inquire::Select::new("Payment method:", payment_options)
            .prompt()
            .context("reading payment method from user input")?
            .value;

        let mut receipt = Receipt {
            invoice_num,
            date: date_string,
            payment_method,
        };

        receipt = receipt.edit_yaml().context("editing receipt yaml")?;

        Ok(receipt)
    }

    pub fn filename(&self) -> String {
        format!("{}.yaml", self.invoice_num)
    }

    pub fn save(&self, config: &Config) -> anyhow::Result<()> {
        let projects_dir = get_receipts_dir(config).context("getting receipts directory")?;
        let path = projects_dir.join(self.filename());
        let file = File::create(path).context("creating receipt yaml file")?;

        serde_yaml::to_writer(file, self).context("serializing receipt yaml")?;

        Ok(())
    }

    pub fn collect(self, config: &Config) -> anyhow::Result<FullReceipt> {
        let invoice = find_invoice(self.invoice_num, config).context("finding invoice")?;
        let project = find_project(&invoice.project_ref, config).context("finding project")?;
        let client = find_client(&project.client_ref, config).context("finding client")?;

        let full_receipt = FullReceipt {
            me: config.me.clone(),
            receipt: self,
            invoice,
            project,
            client,
        };
        Ok(full_receipt)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, Template)]
#[serde(deny_unknown_fields)]
#[template(path = "receipt.tex")]
pub struct FullReceipt {
    pub me: Me,
    pub receipt: Receipt,
    pub invoice: Invoice,
    pub project: Project,
    pub client: Client,
}

impl FullReceipt {
    pub fn filename(&self) -> String {
        let name_no_whitespace = self.me.name.split_whitespace().collect::<Vec<_>>().join("");

        format!("Receipt_{}_{}.pdf", name_no_whitespace, self.invoice.number)
    }

    pub fn render_pdf(
        &self,
        pdf_output_path: impl AsRef<Path>,
        show_tex: bool,
    ) -> anyhow::Result<()> {
        let rendered_tex = Template::render(self).context("rendering receipt template")?;

        if show_tex {
            println!("Final LaTeX:\n\n{}", &rendered_tex);
        }

        let invoice_class = Asset {
            data: include_bytes!("../assets/CSMinimalInvoice.cls").to_vec(),
            filename: "CSMinimalInvoice.cls".to_owned(),
        };
        let assets = &[invoice_class];
        compile_latex(&rendered_tex, pdf_output_path.as_ref(), assets)
            .context("compiling receipt LaTeX to PDF")?;

        Ok(())
    }

    pub fn save_pdf(&self, config: &Config, show_tex: bool) -> anyhow::Result<PathBuf> {
        let pdfs_dir = get_pdfs_dir(config).context("getting receipts directory")?;
        let path = pdfs_dir.join(self.filename());

        self.render_pdf(&path, show_tex)
            .context("generating receipt PDF")?;

        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use time::macros::date;

    use super::payable_invoices;
    use crate::{id::Id, invoice::Invoice};

    fn invoice(number: u32) -> Invoice {
        Invoice {
            number,
            project_ref: Id::new("Manhattan".to_owned()),
            date: date!(2023 - 02 - 17).try_into().unwrap(),
            due_date: date!(2023 - 02 - 24).try_into().unwrap(),
            items: Vec::new(),
            conditions: None,
            voided: None,
        }
    }

    #[test]
    fn test_payable_invoices_skips_voided_and_paid() -> anyhow::Result<()> {
        let mut voided = invoice(2);
        voided.void(date!(2023 - 02 - 20).try_into()?)?;
        let invoices = vec![invoice(1), voided, invoice(3), invoice(4)];
        let receipts: HashSet<u32> = [3].into_iter().collect();

        let numbers: Vec<u32> = payable_invoices(invoices, &receipts)
            .into_iter()
            .map(|inv| inv.number)
            .collect();
        assert_eq!(numbers, vec![1, 4]);
        Ok(())
    }
}
