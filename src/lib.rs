use anyhow::Context;
use clap::{Parser, Subcommand};
use cli::print_title;
use config::Config;
use project::Project;

use crate::{client::Client, date::DateString, invoice::Invoice, receipt::Receipt};

pub mod address;
pub mod cli;
pub mod client;
pub mod completion;
pub mod config;
pub mod contact;
pub mod date;
pub mod id;
pub mod invoice;
pub mod latex;
pub mod me;
pub mod payment_terms;
pub mod price;
pub mod project;
pub mod receipt;
pub mod storage;

#[derive(Subcommand)]
enum Command {
    /// Get or create client.
    Client,
    /// List all saved clients.
    ListClients,
    /// Generate an invoice.
    Invoice {
        /// Print latex source before rendering
        #[arg(long)]
        show_tex: bool,
    },
    /// Void an invoice.
    Void {
        /// Invoice number to void (prompts if omitted)
        number: Option<u32>,
        /// Print latex source before rendering
        #[arg(long)]
        show_tex: bool,
    },
    /// Generate a receipt.
    Receipt {
        /// Print latex source before rendering
        #[arg(long)]
        show_tex: bool,
    },
    /// Get or create project.
    Project,
    // Edit personal info.
    // Me,
}

#[derive(Parser)]
struct Opts {
    #[command(subcommand)]
    command: Command,
}

fn get_or_create_client(config: &Config) -> anyhow::Result<()> {
    let client = Client::get_or_create_from_user_input(config)
        .context("getting or creating client from user input")?;

    println!("got client: {:#?}", client);

    Ok(())
}

fn generate_invoice(config: &Config, show_tex: bool) -> anyhow::Result<()> {
    let invoice =
        Invoice::create_from_user_input(config).context("creating invoice from user input")?;
    invoice.save(config).context("saving invoice yaml")?;

    let full_invoice = invoice
        .collect(config)
        .context("collecting all invoice information")?;

    println!("\nGenerating PDF...");
    let pdf_path = full_invoice
        .save_pdf(config, show_tex)
        .context("saving invoice PDF")?;
    println!("Invoice PDF saved to {:?}", pdf_path);

    let beancount_path = full_invoice
        .save_beancount(config)
        .context("saving invoice beancount file")?;
    println!("Invoice beancount file saved to {:?}", beancount_path);

    Ok(())
}

fn void_invoice(config: &Config, number: Option<u32>, show_tex: bool) -> anyhow::Result<()> {
    let receipt_nums = Receipt::list(config).context("listing receipts")?;

    let number = match number {
        Some(number) => number,
        None => {
            let mut open_numbers = Vec::new();
            for n in Invoice::list(config).context("listing invoices")? {
                // One unreadable invoice must not block voiding the others.
                match Invoice::load(n, config) {
                    Ok(invoice) => {
                        if !invoice.is_voided() && invoice.ensure_no_receipt(&receipt_nums).is_ok()
                        {
                            open_numbers.push(n);
                        }
                    }
                    Err(err) => eprintln!("warning: skipping invoice {}: {:#}", n, err),
                }
            }
            open_numbers.sort_unstable();
            if open_numbers.is_empty() {
                anyhow::bail!("no invoices to void");
            }
            inquire::Select::new("Invoice to void:", open_numbers)
                .prompt()
                .context("reading invoice number from user input")?
        }
    };

    if !Invoice::exists(number, config).context("checking invoice exists")? {
        anyhow::bail!("invoice {} not found", number);
    }
    let invoice = Invoice::load(number, config).context("loading invoice")?;
    if invoice.is_voided() {
        anyhow::bail!("invoice {} is already voided", number);
    }
    invoice.ensure_no_receipt(&receipt_nums)?;

    let paid = inquire::Confirm::new("Has any payment been received on this invoice?")
        .with_default(false)
        .prompt()
        .context("reading payment confirmation from user input")?;
    if paid {
        anyhow::bail!("voiding invoices with payments received is not supported (no refunds)");
    }

    // Convert the invoice `DateString` to the `chrono` type used by inquire.
    let min_date = chrono::NaiveDate::parse_from_str(&invoice.date.to_string(), "%Y-%m-%d")
        .context("parsing invoice date")?;
    let chrono_date = inquire::DateSelect::new("Void date:")
        .with_min_date(min_date)
        .prompt()
        .context("reading void date from user input")?;
    // Convert `chrono::Date` to `DateString`.
    let void_date = DateString::try_new(chrono_date.to_string())
        .context("parsing void DateString from user input")?;

    let confirmed = inquire::Confirm::new(&format!("Void invoice #{}?", number))
        .with_default(false)
        .prompt()
        .context("reading confirmation from user input")?;
    if !confirmed {
        anyhow::bail!("aborted; invoice not voided");
    }

    println!("\nGenerating void PDF...");
    let output = invoice
        .apply_void(void_date, config, show_tex)
        .context("voiding invoice")?;
    println!("Void invoice PDF saved to {:?}", output.pdf);
    println!("Reversing beancount file saved to {:?}", output.beancount);

    Ok(())
}

fn generate_receipt(config: &Config, show_tex: bool) -> anyhow::Result<()> {
    let receipt =
        Receipt::create_from_user_input(config).context("creating receipt from user input")?;
    receipt.save(config).context("saving receipt")?;

    let full_receipt = receipt
        .collect(config)
        .context("collecting all receipt information")?;

    println!("\nGenerating PDF...");
    let path = full_receipt
        .save_pdf(config, show_tex)
        .context("saving receipt PDF")?;
    println!("Receipt PDF saved to {:?}", path);

    Ok(())
}

fn list_clients(config: &Config) -> anyhow::Result<()> {
    let client_names = Client::list(config).context("listing clients")?;

    for name in client_names {
        println!("- {}", name)
    }

    Ok(())
}

fn get_or_create_project(config: &Config) -> anyhow::Result<()> {
    let project = Project::get_or_create_from_user_input(config)
        .context("getting or creating project from user input")?;

    println!("project: {:#?}", project);

    Ok(())
}

pub fn run() -> anyhow::Result<()> {
    let opts = Opts::parse();

    print_title("pdoc");

    let config = Config::load()?;

    match opts.command {
        Command::Client => get_or_create_client(&config)?,
        Command::ListClients => list_clients(&config)?,
        Command::Invoice { show_tex } => generate_invoice(&config, show_tex)?,
        Command::Void { number, show_tex } => void_invoice(&config, number, show_tex)?,
        Command::Receipt { show_tex } => generate_receipt(&config, show_tex)?,
        Command::Project => get_or_create_project(&config)?,
    }

    Ok(())
}
