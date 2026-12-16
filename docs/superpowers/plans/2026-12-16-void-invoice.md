# Void Invoice Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add `pdoc void [number]`, which marks an unpaid invoice void, renders a VOID-stamped PDF, and writes a reversing beancount entry.

**Architecture:** `Invoice` gains an optional `voided` date. `FullInvoice` renders the template with a diagonal VOID overlay when voided, and builds the beancount transaction through one shared function that can negate amounts. The CLI layer (`src/lib.rs`) handles prompts only; all logic lives in testable `Invoice`/`FullInvoice` methods.

**Tech Stack:** Rust 2021, askama template `templates/invoice.tex`, texrender/latexmk (texliveMedium has `tikz`), beancount-core, clap, inquire, time.

**Spec:** `docs/superpowers/specs/2026-12-16-void-invoice-design.md`

## Global Constraints

- Originals are never modified or deleted: original PDF, original `Invoice_<n>.beancount` stay as-is.
- Void PDF filename: `Invoice_<NameNoWhitespace>_<n>_VOID.pdf` (original is `Invoice_<NameNoWhitespace>_<n>.pdf`).
- Reversal file: `Invoice_<n>_void.beancount`, in `get_beancount_dir`.
- Reversal narration: `VOID Invoice #<n> - <project name>`; dated the void date; same two accounts as the original; both amounts negated.
- YAML key is `voided: <YYYY-MM-DD>`; it must be omitted when `None` (existing `test_serialize_invoice` expects exact YAML without it) and old YAML without it must still load.
- Voiding twice is an error; `pdoc invoice` must refuse to edit a voided invoice; invoice numbers are never reused.
- Not supported: paid invoices/refunds. `pdoc void` asks "Has any payment been received on this invoice?" and aborts on yes.
- No new dependencies.
- Commits: end messages with `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`. The user asked for unsigned commits (GPG pinentry times out here): use `git -c commit.gpgsign=false commit ...`.

## Review Focus

- Void date earlier than the invoice date: rejected with an error (tested in Task 1).
- Void of an invoice number that doesn't exist: clear error, nothing written (Task 4).
- PDF render or beancount write fails midway: the YAML must NOT already say voided, so the user can retry (Task 4 orders writes: PDF, beancount, then YAML).
- Pre-existing YAML without `voided` still loads and serializes unchanged (Task 1).
- Voided invoice re-entered via `pdoc invoice <same number>`: refused (Task 1 `ensure_editable`).

---

### Task 1: `voided` field and state transitions

**Files:**
- Modify: `src/invoice.rs` (struct `Invoice`, `create_from_user_input`, unit tests)
- Modify: `tests/common/mod.rs` (`sample_invoice` literal)

**Interfaces:**
- Produces on `Invoice`:
  - field `pub voided: Option<DateString>` with `#[serde(default, skip_serializing_if = "Option::is_none")]`
  - `pub fn is_voided(&self) -> bool`
  - `pub fn ensure_editable(&self) -> anyhow::Result<()>` — error if voided
  - `pub fn void(&mut self, date: DateString) -> anyhow::Result<()>` — errors if already voided or if `date` is before `self.date`; otherwise sets `voided`

- [ ] **Step 1: Write failing tests** in `src/invoice.rs` `mod test` (use a helper building an `Invoice` dated 2023-02-17, `voided: None`):
  - `test_voided_omitted_when_none`: existing `test_serialize_invoice` still passes unchanged (add `voided: None` to its literal).
  - `test_deserialize_without_voided`: YAML without the key parses to `voided == None`.
  - `test_serialize_voided`: after `void(2023-03-01)`, YAML ends with `voided: 2023-03-01\n`.
  - `test_void_twice_errors`: second `void` returns `Err`, `voided` keeps the first date.
  - `test_void_before_invoice_date_errors`: `void(2023-02-01)` is `Err` and leaves `voided == None`.
  - `test_void_same_day_ok`.
  - `test_ensure_editable_rejects_voided`: `Ok` before voiding, `Err` after.
- [ ] **Step 2: Run** `cargo test --lib invoice::` — Expected: compile failure / FAIL (field and methods undefined).
- [ ] **Step 3: Implement** the field and methods above. Compare dates by converting both `DateString`s to `time::Date` (`TryInto`). Add `voided: None` to every `Invoice { .. }` literal (`create_from_user_input`, unit tests, `tests/common/mod.rs`). In `create_from_user_input`, call `ensure_editable()` right after loading an existing invoice, before `edit_yaml`.
- [ ] **Step 4: Run** `cargo test` (all unit tests; integration tests need latexmk, run them if available) — Expected: PASS.
- [ ] **Step 5: Commit** `git add src/invoice.rs tests/common/mod.rs && git -c commit.gpgsign=false commit -m "Add voided state to Invoice"`.

### Task 2: Reversing beancount entry

**Files:**
- Modify: `src/invoice.rs` (`FullInvoice`)
- Test: unit tests in `src/invoice.rs`

**Interfaces:**
- Consumes: `Invoice::void`, `is_voided` (Task 1).
- Produces on `FullInvoice`:
  - private `fn build_transaction(&self, reverse: bool) -> anyhow::Result<Transaction<'_>>` — extracted from today's `write_beancount_to`; when `reverse`, date is `invoice.voided` (error if `None`), narration is `VOID Invoice #<n> - <project>`, and both posting amounts are negated. `write_beancount_to` calls it with `false` and its output must be byte-identical to today's.
  - `pub fn write_void_beancount_to_string(&self) -> anyhow::Result<String>`
  - `pub fn save_void_beancount(&self, config: &Config) -> anyhow::Result<PathBuf>` writing `Invoice_<n>_void.beancount`

- [ ] **Step 1: Write failing tests** (reuse `create_full_test_invoice`; call `invoice.void(..)` with 2023-02-01):
  - `test_void_beancount_reverses_amounts`: parse output with `beancount_parser::parse`; expect one transaction dated `2023-02-01`, narration `VOID Invoice #17 - Test Project #1`, postings `Income:TestClient1 -29.50 USD` and `Assets:AccountsReceivable -29.50 USD` (mirror the structure of `test_write_beancount`, including `.source(Some(...))`).
  - `test_void_beancount_requires_voided`: on an unvoided invoice returns `Err`.
  - `test_original_beancount_unchanged`: existing `test_write_beancount` passes untouched.
- [ ] **Step 2: Run** `cargo test --lib invoice::` — Expected: FAIL.
- [ ] **Step 3: Implement** via the extraction described. Do not change sign handling of the original entry.
- [ ] **Step 4: Run** `cargo test --lib` — Expected: PASS.
- [ ] **Step 5: Commit** "Add reversing beancount entry for voided invoices".

### Task 3: VOID overlay in the PDF

**Files:**
- Modify: `templates/invoice.tex`, `src/invoice.rs` (`FullInvoice::filename`)
- Test: unit tests in `src/invoice.rs`

**Interfaces:**
- Consumes: `is_voided` (Task 1).
- Produces: `FullInvoice::filename()` returns `..._<n>_VOID.pdf` when voided; template output contains a VOID overlay only when voided.

- [ ] **Step 1: Write failing tests:**
  - `test_filename_void_suffix`: `Invoice_TestUser_17.pdf` before voiding, `Invoice_TestUser_17_VOID.pdf` after.
  - `test_template_has_void_overlay_only_when_voided`: `Template::render(&full)` contains `VOID` only after `void(..)`. Use a unique marker such as a `% VOID-OVERLAY` comment plus the `\node` text so the check is not satisfied by other text.
- [ ] **Step 2: Run** `cargo test --lib invoice::` — Expected: FAIL.
- [ ] **Step 3: Implement.** In `invoice.tex` add `\usepackage{tikz}` after `\documentclass` and, right after `\begin{document}`, an `{% if invoice.is_voided() %}` block drawing a `tikzpicture[remember picture, overlay]` node at `current page.center`: `rotate=45`, text `VOID`, ~150pt bold, light red/grey with opacity so content stays legible. Update `filename()` for the suffix.
- [ ] **Step 4: Run** `cargo test --lib` — Expected: PASS. Then render once by hand (Task 4's integration test covers this automatically) and look at the PDF: the stamp is diagonal, centered, and readable text underneath. Report what you saw.
- [ ] **Step 5: Commit** "Render VOID overlay on voided invoice PDFs".

### Task 4: `pdoc void` command and workflow

**Files:**
- Modify: `src/lib.rs` (`Command::Void`, `void_invoice`, `run`), `src/invoice.rs`, `README.md`
- Test: `tests/pdf_workflow.rs`

**Interfaces:**
- Consumes: Tasks 1–3, `find_invoice`, `FullInvoice::{save_pdf, save_void_beancount}`, `Invoice::save`.
- Produces:
  - `Invoice::apply_void(mut self, date: DateString, config: &Config, show_tex: bool) -> anyhow::Result<VoidOutput>` where `pub struct VoidOutput { pub pdf: PathBuf, pub beancount: PathBuf }`. Order: load via `void()` on a copy, `collect`, `save_pdf`, `save_void_beancount`, and only then `save` the YAML. Any failure before that leaves the YAML unvoided.
  - CLI: `Command::Void { number: Option<u32>, #[arg(long)] show_tex: bool }` with doc comment `/// Void an invoice.`

- [ ] **Step 1: Write failing integration tests** in `tests/pdf_workflow.rs` (call `assert_latexmk_available()` first, as the others do):
  - `void_workflow_produces_void_pdf_and_reversal`: save `sample_invoice`, run `apply_void(2023-01-10)`; assert `Invoice_TestUser_17_VOID.pdf` is a valid PDF, `Invoice_17_void.beancount` exists, original `17.yaml` now contains `voided: 2023-01-10`, and the original PDF/beancount files created before voiding are still present.
  - `void_failure_leaves_yaml_unvoided`: make the write fail (e.g. point the invoice at a missing project so `collect` errors) and assert the saved YAML has no `voided`.
  - `void_twice_fails`: second `apply_void` errors, no new files.
- [ ] **Step 2: Run** `cargo test --test pdf_workflow` — Expected: FAIL (`apply_void` undefined).
- [ ] **Step 3: Implement `apply_void`** as specified. Then `void_invoice(config, number, show_tex)` in `src/lib.rs`: if `number` is `None`, `inquire::Select` over `Invoice::list` numbers that are not voided (sorted; error "no invoices to void" if none); `find_invoice`; `Confirm` "Has any payment been received on this invoice?" (default false) → bail with a message saying paid invoices aren't supported; `DateSelect` "Void date:" (default today, converted like the invoice date prompt in `create_from_user_input`); `Confirm` "Void invoice #n?" ; call `apply_void`; print both paths. Wire into `run`.
- [ ] **Step 4: README**: add a "Voiding an invoice" section: what it produces, unpaid-only limitation, and the tip to note "Supersedes invoice #N" in terms and conditions of replacement invoices.
- [ ] **Step 5: Run** `cargo test` (everything) and `cargo clippy` if available — Expected: PASS, no new warnings. Also run `cargo run -- void --help` to confirm the subcommand is registered.
- [ ] **Step 6: Commit** "Add pdoc void command".
