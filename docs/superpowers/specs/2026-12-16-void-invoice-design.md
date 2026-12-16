# Void invoice

## Intent
Cancel an unpaid invoice sent in error or being replaced (e.g. split into installments), keeping an audit trail and a correct ledger.

## Goals
- `pdoc void [number]`: pick/accept an invoice number, confirm, mark it voided.
- Generate `Invoice_<Name>_<n>_VOID.pdf` with a large diagonal VOID overlay; original PDF untouched.
- Write `Invoice_<n>_void.beancount`: the original entry's postings with negated amounts, dated the void date, narration "VOID Invoice #n".
- Invoice YAML gains optional `voided: <date>`.
- Refuse to void twice; `pdoc invoice` refuses to edit a voided invoice. Numbers are never reused.

## Non-goals
- Refunds / voiding paid invoices (receipts are not linked to invoices). The command asks "Has any payment been received?" and stops on yes.
- Fixing the existing unbalanced original beancount entry (separate change).
- Linking replacement invoices (users note "Supersedes #N" in conditions).

## Approaches
1. Reversing entry + new VOID PDF, originals kept (chosen): audit trail, net zero regardless of original entry's sign issue.
2. Delete original ledger entry/files: loses history; rejected.
3. Overwrite original PDF with VOID: loses the as-sent document; rejected.

## Left to builder
LaTeX overlay mechanism (e.g. TikZ/eso-pic in invoice.tex, conditional on voided), CLI prompt wording.
