mod common;

use common::{
    assert_latexmk_available, assert_valid_pdf, sample_invoice, sandbox_config,
    seed_client_and_project,
};
use pdoc::{
    date::DateString,
    receipt::Receipt,
    storage::{get_beancount_dir, get_invoices_dir, get_pdfs_dir, get_receipts_dir},
};
use tempfile::TempDir;

#[test]
fn invoice_full_workflow_produces_pdf_and_beancount() -> anyhow::Result<()> {
    assert_latexmk_available();

    let temp = TempDir::new()?;
    let config = sandbox_config(&temp)?;
    let (_, project_ref) = seed_client_and_project(&config)?;

    let invoice = sample_invoice(project_ref)?;
    invoice.save(&config)?;

    let invoices_dir = get_invoices_dir(&config)?;
    let invoice_yaml = invoices_dir.join("17.yaml");
    assert!(
        invoice_yaml.is_file(),
        "expected invoice yaml at {:?}",
        invoice_yaml
    );

    let full_invoice = invoice.collect(&config)?;
    let pdf_path = full_invoice.save_pdf(&config, false)?;
    assert_valid_pdf(&pdf_path)?;

    let expected_pdf_name = "Invoice_TestUser_17.pdf";
    assert_eq!(
        pdf_path,
        get_pdfs_dir(&config)?.join(expected_pdf_name),
        "unexpected invoice PDF path"
    );

    let beancount_path = full_invoice.save_beancount(&config)?;
    let expected_beancount = get_beancount_dir(&config)?.join("Invoice_17.beancount");
    assert_eq!(beancount_path, expected_beancount);
    assert!(beancount_path.is_file());

    Ok(())
}

#[test]
fn receipt_full_workflow_produces_pdf() -> anyhow::Result<()> {
    assert_latexmk_available();

    let temp = TempDir::new()?;
    let config = sandbox_config(&temp)?;
    let (_, project_ref) = seed_client_and_project(&config)?;

    let invoice = sample_invoice(project_ref)?;
    invoice.save(&config)?;

    let receipt = Receipt {
        invoice_num: invoice.number,
        date: DateString::try_new("2023-01-14".to_owned())?,
        payment_method: "PayPal".to_owned(),
    };
    receipt.save(&config)?;

    let receipts_dir = get_receipts_dir(&config)?;
    let receipt_yaml = receipts_dir.join("17.yaml");
    assert!(
        receipt_yaml.is_file(),
        "expected receipt yaml at {:?}",
        receipt_yaml
    );

    let full_receipt = receipt.collect(&config)?;
    let pdf_path = full_receipt.save_pdf(&config, false)?;
    assert_valid_pdf(&pdf_path)?;

    let expected_pdf_name = "Receipt_TestUser_17.pdf";
    assert_eq!(
        pdf_path,
        get_pdfs_dir(&config)?.join(expected_pdf_name),
        "unexpected receipt PDF path"
    );

    Ok(())
}

#[test]
fn void_workflow_produces_void_pdf_and_reversal() -> anyhow::Result<()> {
    assert_latexmk_available();

    let temp = TempDir::new()?;
    let config = sandbox_config(&temp)?;
    let (_, project_ref) = seed_client_and_project(&config)?;

    let invoice = sample_invoice(project_ref)?;
    invoice.save(&config)?;
    let full_invoice = invoice.clone().collect(&config)?;
    let original_pdf = full_invoice.save_pdf(&config, false)?;
    let original_beancount = full_invoice.save_beancount(&config)?;
    let pdf_before = std::fs::read(&original_pdf)?;
    let beancount_before = std::fs::read(&original_beancount)?;

    let output = invoice.apply_void(
        DateString::try_new("2023-01-10".to_owned())?,
        &config,
        false,
    )?;

    assert_eq!(
        output.pdf,
        get_pdfs_dir(&config)?.join("Invoice_TestUser_17_VOID.pdf")
    );
    assert_valid_pdf(&output.pdf)?;
    assert_eq!(
        output.beancount,
        get_beancount_dir(&config)?.join("Invoice_17_void.beancount")
    );
    assert!(output.beancount.is_file());

    let yaml = std::fs::read_to_string(get_invoices_dir(&config)?.join("17.yaml"))?;
    assert!(yaml.contains("voided: 2023-01-10"), "yaml was: {}", yaml);

    assert_eq!(
        std::fs::read(&original_pdf)?,
        pdf_before,
        "original PDF modified"
    );
    assert_eq!(
        std::fs::read(&original_beancount)?,
        beancount_before,
        "original beancount modified"
    );

    Ok(())
}

#[test]
fn void_failure_leaves_yaml_unvoided() -> anyhow::Result<()> {
    assert_latexmk_available();

    let temp = TempDir::new()?;
    let config = sandbox_config(&temp)?;
    // No project/client seeded, so `collect` fails.
    let invoice = sample_invoice(pdoc::id::Id::new("Missing Project".to_owned()))?;
    invoice.save(&config)?;

    let result = invoice.apply_void(
        DateString::try_new("2023-01-10".to_owned())?,
        &config,
        false,
    );
    assert!(result.is_err());

    let yaml = std::fs::read_to_string(get_invoices_dir(&config)?.join("17.yaml"))?;
    assert!(!yaml.contains("voided"), "yaml was: {}", yaml);
    assert!(!get_beancount_dir(&config)?
        .join("Invoice_17_void.beancount")
        .exists());

    Ok(())
}

#[test]
fn void_twice_fails() -> anyhow::Result<()> {
    assert_latexmk_available();

    let temp = TempDir::new()?;
    let config = sandbox_config(&temp)?;
    let (_, project_ref) = seed_client_and_project(&config)?;

    let invoice = sample_invoice(project_ref)?;
    invoice.save(&config)?;
    invoice.clone().apply_void(
        DateString::try_new("2023-01-10".to_owned())?,
        &config,
        false,
    )?;

    let void_pdf = get_pdfs_dir(&config)?.join("Invoice_TestUser_17_VOID.pdf");
    let void_bc = get_beancount_dir(&config)?.join("Invoice_17_void.beancount");
    std::fs::remove_file(&void_pdf)?;
    std::fs::remove_file(&void_bc)?;

    // Reload the saved (voided) invoice and try again.
    let voided = pdoc::invoice::Invoice::load(17, &config)?;
    let result = voided.apply_void(
        DateString::try_new("2023-01-11".to_owned())?,
        &config,
        false,
    );
    assert!(result.is_err());
    assert!(!void_pdf.exists(), "second void wrote a PDF");
    assert!(!void_bc.exists(), "second void wrote beancount");

    Ok(())
}
