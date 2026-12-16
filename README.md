# pdoc

`pdoc` (payment documents) is a command-line invoice / receipt generator, which stores user/client/project info as yaml files, and produces PDFs via `pdflatex` from a simple template.

## Configuration

The configuration path is `~/.config/pdoc/config.toml`.
Current options include:

* `data_dir` - directory where produced yaml and PDF files are stored
  * must be an absolute path
  * `~` will be expanded to the current user's home directory

Project YAML files (under the data directory’s `projects/` folder) may include optional default payment terms:

```yaml
payment_terms:
  days: 14
  day_kind: business   # or calendar
```

When both fields are set, new invoices for that project skip the payment-term prompts and compute `due_date` from the invoice date. Business days count Monday–Friday only (weekends are skipped).

## Dependencies

This program requires `latexmk` to be available on the system to render PDFs (via the `texrender` crate).
Integration tests that exercise PDF generation also require `latexmk` on `PATH` (`cargo test` will fail if it is missing). The Nix dev shell (`nix develop`) includes a TeX environment suitable for running those tests.

## Voiding an invoice

`pdoc void [number]` marks an invoice void. It records `voided: <date>` in the invoice YAML, renders a PDF with a diagonal VOID overlay (`Invoice_<Name>_<n>_VOID.pdf`), and writes a reversing beancount entry (`Invoice_<n>_void.beancount`) dated the void date with both amounts negated. The original PDF and beancount file are left untouched. A voided invoice cannot be edited, and its number is never reused.

Only unpaid invoices can be voided. Invoices that already have a receipt are refused (and omitted from the interactive picker). For payments not recorded as a receipt, `pdoc void` asks whether any payment has been received and aborts if so (refunds are not supported).

Tip: if you issue a replacement invoice, add "Supersedes invoice #N" to its terms and conditions.
