# Mini ERP

A Windows desktop ERP for small manufacturers in India: sales, purchase, stock by lot, production, quality,
GST invoices, accounts and payroll. All data stays in one file on your own PC.

**[Download the installer](https://github.com/parandhama9999-creator/mini-erp/releases/latest)** (Windows 10 or 11, 64-bit)

You may try it free for 30 days. After that you need a paid licence, see [LICENSE.txt](LICENSE.txt).
The source code is public so that you can read and check it. It is not open source.

![Dashboard with sample data](docs/dashboard.png)

## What it covers

| Module | Screens |
|---|---|
| Sales | Leads, customers, quotations, sales orders, deliveries, GST invoices, credit notes |
| Purchase | Suppliers, purchase orders, goods receipts by heat, bills, debit notes |
| Inventory | Items, stock by lot, stock ledger, planning (MRP), traceability both ways |
| Production | Work orders, job cards, bills of material, routings, work centres, maintenance |
| Quality | Inspection plans, inspections with lot hold, certificate of conformance, non-conformance, calibration |
| Accounts | Receipts and payments, day book, journals, chart of accounts, fixed asset register |
| People | Employees, attendance, payroll, payslips |
| Reports | 28 reports: registers, ageing, GST and HSN summaries, trial balance, profit and loss, balance sheet, edit log and others. All can be exported (CSV) and printed |
| Admin | Company, users and roles, audit log, backups, "Check the books" |

## GST and record keeping

- Tax invoices, credit notes and delivery challans are laid out to carry the details that the CGST Rules ask for.
  Invoices and challans print in three marked copies. The preview lists any detail that is still missing.
- Numbers run in one series per financial year (April to March), such as `SI-26-27-0001`.
- An issued invoice keeps the names, addresses and item descriptions it was issued with, even if those records change later.
- The edit log records every record added, changed or deleted, with the values before and after, the time and the user.
  It is written by the database itself, and there is no setting to turn it off.
- A backup is made at the first sign-in each day. The last 30 are kept. A second folder, such as another drive, can be set.

This version does **not** cover the following. If you need them, you must handle them in another way.

- E-invoices (IRN), e-way bills and filing of returns
- Bills of supply, exports, supplies to special economic zones, reverse charge and the composition scheme
- PF, ESI, professional tax, TDS and TCS
- Several warehouses, several PCs sharing one database, foreign currency, depreciation runs and approval steps

It is a record-keeping tool, not tax or legal advice. Ask your accountant to check the setup before you use it for real filings.

## Rules worth knowing

- Every stock movement posts its own accounting entry, so inventory in the accounts always equals the stock ledger.
- Stock is valued at moving average **material** cost. Machine and labour cost appears in the "Work order cost" report
  but is not added to stock value; salaries are an expense of the month.
- A lot with a pending inspection cannot be issued or dispatched.
- Posted entries, stock movements and both logs cannot be edited or deleted. Mistakes are corrected with a cancellation,
  a note or a journal entry.
- Recording a payment does not send money. It only records what already moved.

## Installing

The installer is not signed with a publisher certificate yet, so Windows may show a "Windows protected your PC" message.
Before continuing, compare the file with the SHA-256 value on the release page:

    Get-FileHash .\MiniERP-*-setup.exe

On first start the app asks for your company and an administrator password. There is no default password, and a forgotten
administrator password cannot be recovered. The data is in `%APPDATA%\com.minierp.desktop\erp.db`, with backups beside it.
Exports are saved to your Downloads folder.

To update, close Mini ERP and run the newer installer. Your data stays where it is.

### Restoring a backup

1. Close Mini ERP.
2. In the data folder, move `erp.db` somewhere safe, together with `erp.db-wal` and `erp.db-shm` if they are there.
3. Copy the backup you want from `backups` into the data folder and name it `erp.db`.
4. Start Mini ERP, sign in, and run "Check the books" under Admin, Company.

Try this once on a spare PC before you depend on it.

### Moving to another PC

Install Mini ERP on the new PC and start it once, then close it. Copy the newest backup from the old PC and put it in place
as described above. Then stop using the old PC, because the two copies do not update each other.

## If something goes wrong

| What you see | What to do |
|---|---|
| "Windows protected your PC" | The installer is not signed yet. Check the file as described under [Installing](#installing), then choose **More info** and **Run anyway**. |
| The window stays empty or does not appear | Restart the PC. If that does not help, install the [WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/) from Microsoft, which draws the window. Your data is not affected. |
| "Mini ERP cannot open its data" | The message says whether the file is damaged, read-only, in use or from a newer version, and what to do about it. |
| The set-up screen, although you have used the app before | Each Windows account has its own data, so first check that you are signed in to Windows as usual. If you are, the data file is missing. Do not set up again. [Restore a backup](#restoring-a-backup). |
| "Wrong user name or password." | Check Caps Lock. An administrator can set a new password under Admin, Users. Keep two administrators, because a forgotten administrator password cannot be recovered. |
| "Your role ... is not allowed to do this." | An administrator can change your role under Admin, Users. |
| "Backup problem" | Your work is saved, but today's extra copy was not made. Check that the second backup folder, under Admin, Company, can be reached and has space. |
| A lot "is on hold until its inspection is done" | Record the result under Quality, Inspections. |
| The invoice preview lists missing details | Fill them in for the company, the customer or the item, then open the invoice again. |
| Totals look wrong | Use "Check the books" under Admin, Company. Admin, Audit Log leads to the edit log, which shows who changed what and when. |

If the problem stays, [open an issue](https://github.com/parandhama9999-creator/mini-erp/issues) with the version from the About
screen, what you did, and the exact message. Issues are public, so leave out business data and personal details.

## Code

- `erp-core/`: all business rules, permissions and storage. No screen code.
- `erp-app/`: the desktop window (Tauri). It forwards every call to `erp-core/src/api.rs`.
- `ui/`: the screens, in plain HTML, CSS and JavaScript with no build step.
- `tools/notices.py`: writes `THIRD-PARTY-NOTICES.txt` and stops if a library's licence has not been reviewed.
- `tools/check-installer.ps1`: used by GitHub to check that installing, updating and uninstalling keep the data.

A database change goes into a new `schema_vN.sql` file. Files already released are never edited, so existing data can be upgraded.
A new report needs only an entry in `reports.rs`.

### Building

Install Rust, and Visual Studio Build Tools with the "Desktop development with C++" workload. Run Cargo from PowerShell,
not Git Bash, which has its own `link` that hides the Microsoft linker.

    cargo test -p erp-core                          # business-rule tests
    cargo run -p erp-app                            # the desktop app
    cargo run -p erp-core --example dev_server      # the screens in a browser at 127.0.0.1:4780, with throwaway data

For an installer, run `cargo install tauri-cli --version "^2"` once, then `cargo tauri build` inside `erp-app`.

GitHub tests every change and builds the installer from this source on its own Windows machines
(see `.github/workflows/build.yml`). The released installer is one of those builds.

## Licence and contact

Copyright (c) 2026 parandhama9999-creator. All rights reserved. See [LICENSE.txt](LICENSE.txt) for the terms and
[THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt) for the libraries it uses.
To buy a licence, [open an issue](https://github.com/parandhama9999-creator/mini-erp/issues).
Issues are public, so do not put business data or personal details in them.
Pull requests are not accepted, so that the copyright stays with one owner.
