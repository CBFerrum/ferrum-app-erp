# Changelog

## ERP 0.44.0: the ledger for other apps, subscriptions' life, stored value held, Automatic Payments (Finance 0.15.0)

- The ledger through the gate (accounting 0.4.4): `post_entry` takes a Finance Book's own entry (no party line) and
  `merge` (up to 20000 lines of up to 9 decimals, merged and rounded as the engine does, then balanced); lines may name
  their item; `reverse_entries` with `as_original` dates each reversal like its entry (today where that period is
  closed) and answers its date; new `allocate` and `unallocate` settle an open item for an app's record and undo it,
  under the item's row lock. Assets, the till and payroll post through these instead of ERP's crate.
- A query an app asks through its granted use is answered for the app (stock for a technician's job).
- Subscriptions (Finance package 0.3.x): trials from the plan, days paid elsewhere, set-up fees, agreed prices, a most
  quantity, changes now or from the next period (a plan picker), pause and resume (scheduled too), keep a cancellation
  at the period end, credit notes carried to the next invoice, the customer's own rules (offered plans, five changes a
  day, cancel at the period end); what a plan gives (Subscription Access) and `holds` for other apps; the event
  `finance.subscription_ending` once per end date; "Your subscriptions" on the portal.
- Stored value a customer holds pays their invoice and takes a credit note back without a code (`redeem_held`,
  `refund_held`), and an invoice lists what can pay it (selling 0.2.5); Refund onto an account of units takes units.
- Automatic Payments (connector `finance-payments` 0.1.0 with Payments): renewals and installments taken from the
  customer's default saved method on their days, retried on the company's days and given up cleanly, a notice before a
  charge, Pay Now and Update Payment Method on the portal. An administrator grants Finance "Charge Saved Methods".
- Reports never group, filter or show by a field the reader cannot read; tracking a shipment and three "make" buttons
  need the right to change the record; the last visible actions have contracts; every operation says what an agent's
  call of it is; a Finance dashboard ships with the app and a report layout previews while it is designed.

## ERP 0.43.0: standard cost, revenue contracts (Finance 0.12.0), eleven countries as data

- Standard cost (inventory 0.1.3, accounting 0.4.3): an item valued at Standard Cost keeps its stock at quantity times
  the company's standard; what a document costs above or below it goes to the variance account the document names
  (purchase price variance for purchases, subcontracting and landed cost: Stock Operations 0.3.4, Manufacturing
  Operations 0.3.2; production variance for manufacture; else stock adjustment) and a cancel takes it back to the same
  account. A Standard Cost Update sets standards and revalues what is on hand in one entry; it is never cancelled. An
  item's method changes only with no stock. Accounts 5140 to 5160. docs/standard-cost.md.
- Finance 0.12.0 (package 0.1.2): revenue contracts with performance obligations, the price allocated by standalone
  prices, invoice lines on a contract booked to its liability, recognition over time, at a point and by progress, the
  contract asset, prospective and catch-up changes, a company-wide run and a daily upkeep. docs/revenue-contracts.md.
- Countries as data, each its own add-on 0.1.0: Turkey, South Africa, Switzerland, Israel, Egypt, Nigeria, Kenya, Chile,
  Colombia, Argentina, Peru (rates by category and date, registration numbers with their check digits where the
  authority publishes one, the reverse charge on services from abroad, a return of ERP's sums). Rates are the program's
  table, not yet re-read from each authority.
- Update Items no longer cuts a drop-ship sales line below what was ordered from the supplier for it.
- Add-on routes without an Idempotency-Key get a key made for the request (they were refused at the gate). An app's
  call of ERP's operations through its use is audited naming the app.

## ERP 0.42.0: the financial report designer (accounting 0.4.2)

- A Financial Report Layout is a record: rows take accounts by number range (numbers compared as numbers when both
  are digits, 999 before 1000), root type, account type or group, or are headings, formulas over other rows
  (`[R10] - [R20]`, parsed by the platform's formula parser, exact decimals) or the profit not yet closed to equity;
  columns are periods, years to date and balances, each shifted back by periods or years, or formulas over other
  columns. Saving refuses a bad or repeated code, a formula naming a code that is not there, a cycle, an Accounts row
  with no criterion, a range that starts after its end, and more than 300 rows or 12 columns.
- Run it as the built-in report Financial Statement (`report`: a layout's id or name, so a shipped dashboard keeps
  working) or as the layout's operation `accounting.financial_report.run` (a query with a contract): either way only
  someone who reads every journal entry of the company sees a figure. Amounts are exact text at the company
  currency's precision; accounts with a balance that no row takes are listed in `meta.unplaced`; a division by zero
  is empty. Two layouts are seeded: Income Statement by Type and Balance Sheet by Type. A country's or a standard's
  layout is a seed of its add-on, never code.
- Two operations for another app's record, so no app writes ERP's records or compiles against ERP (Field Service
  first), each on the company: `inventory.company.issue_stock` (inventory 0.1.2) makes and submits a Material Issue of
  the lines from a warehouse, `inventory.company.cancel_issue` cancels one, `inventory.company.stock_available` reads
  what is in a warehouse (no cost), and `selling.company.draft_invoice` (selling 0.2.4) drafts a Sales Invoice keeping
  each line's rate and discount as given. Called directly they act with the caller's rights; called by an app through a
  granted use, with the engine's (the person recorded as who acted), every input checked either way; the documents'
  own paths do the rest (valuation, posting, the period's lock, the negative-stock rule, taxes). The caller's record
  stays on the document as `reference_entity`, `reference_id` (indexed) and `reference_label`.
  `issue_stock` takes `charge_to`, the role of one of the company's own default accounts the issue is charged to
  (`cogs_account`, `stock_adjustment_account`, `default_expense_account`; refused by name when the company has none
  set; empty: stock adjustment); its cancel reverses to the same account.
- The assistant's guide for ERP suggests recording a sale and reviewing last month's books, the two prompts the
  platform's MCP server carried for ERP until it served each app's guide as a resource and a prompt (A4-P8).
- Stock Operations 0.3.3 (package 0.1.1): `make_variants` declares `attributes` as rows `{attribute, value}` (one a
  value; an attribute no row names takes all its values), which Commerce now sends; the older map is refused at the
  gate. The action has its contract.
- Procurement 0.2.4 (package 0.1.2): `make_purchase_order`'s `items` (the lines, by id) is declared with `ask: false`
  (Ferrum's declared-but-not-asked parameter): the gate checks its shape, agents and the API may give it, and the record
  page still asks for the supplier alone.

## ERP 0.41.2: a credit note leaves its order line as invoiced

- A credit note no longer lowers its sales order line's billed quantity (since 0.37.0 every line of a return invoice
  carried its order link, not only drop-ship lines): `billed_qty` on the order line is what was invoiced, returns not
  netted, and the invoice line's `returned_qty` what came back, as Commerce's refunds read them. Drop-ship lines keep
  their sales order link.

## ERP 0.41.1 and Finance 0.11.2: lines posted without a rate, from every caller, told and listed

- Lists and rows as parameters are declared, so the gate refuses a row key or an item no declaration has before any
  handler runs: `update_items` on sales and purchase orders (`items`: line changes; selling 0.2.3, buying 0.1.3),
  Finance's `reconcile` (`vouchers`) and `change_plans` (`plans`), Procurement 0.2.3's `make_rfq`, `make_work_order`,
  `make_stock_entry` (`items`: line ids) and `make_rfq`'s and `send`'s `suppliers`.
- India 0.9.3: a provider's answer to `record_e_invoice`, `record_e_invoice_cancellation` and `record_e_way_bill` is
  one `response` text (the JSON as it came, at most 64 KB), read for the fields each action takes; the e-way bill's
  number may still be typed in instead.
- Stock Operations 0.3.2: `make_variants` takes `attributes` as rows `{attribute, value}`, one a value, as well as the
  older map attribute to values, which Commerce sends until it sends rows; `attributes` is declared as rows then.
- Every posting straight to the ledger (`ledger::post`: another app's own postings, and `accounting.company.post_entry`)
  follows a journal entry's rule: a line given in the company's currency on an account kept in another takes that
  currency's amount at the day's rate, so the account's own balance moves and no caller changes; with no rate, or when
  it is less than that currency's smallest amount, it posts as before and the company's accounts managers are told,
  naming the Exchange Revaluation journal that corrects the account's own balance. A reversal mirrors what it reverses.
  `post_entry` refuses an `amount_txn` finer than its currency.
- A line posted in the company's currency without its amount in its account's own (a journal line marked **Posted
  Without a Rate**, or such a line another app posted) is in neither the account's own balance nor its book value. An
  exchange revaluation now lists such lines up to its day (**Posted Without a Rate**: what posted it, its day, the
  account, the amount in the company's currency), and a foreign bank's reconciliation statement lists its own beneath
  the difference (`meta.posted_without_rate` counts them); neither counts them, as before. Lines reversed by the day
  are left out.

## ERP 0.41.0 and accounting 0.4.1: journal lines in a bank account's currency, a balancing line, settling a party line

Additive, so accounting takes a patch: every caller declaring `^0.4` keeps working. Payments declares `>=0.4.1, <0.5`
for `accounting.journal_entry.create`, `accounting.payment_entry.create` and `accounting.journal_entry.settle_line`.
- A journal line on a bank or cash account kept in another currency is booked in it, as a payment's bank line is: the
  amount in that currency and its rate (the day's when none is given) are kept beside the company's figure. Any other
  line in another currency than a customer's or supplier's is refused, as before.
- **Balances the Entry** on one line in the company's currency: its debit or credit, on the side given, becomes what
  balances the entry once the other lines are rounded. Two such lines, one in another currency, or a figure of zero or
  less are refused.
- `accounting.journal_entry.settle_line` (hidden; submit right; a contract): a customer's or supplier's line of a
  submitted entry is settled against another open item of the same party, account and currency on the other side, as
  far as both are open or the amount given, answering `{settled, left}`. Each side gives up its own value in the
  company's currency; what two rates leave between them goes to the exchange gain or loss account. Both items are
  locked in id order: two at once settle what is open once; the caller's key answers a repeat without settling again.
- A journal entry `settle_line` paired cannot be cancelled, as before: money that came back is a new journal.
- Lines on one account in another currency at different rates or on different sides are posted apart, each with its own
  amount in that currency. Any account kept in another currency takes lines in it, not only bank and cash. A line given
  in the company's currency on an account kept in another is posted with that currency's amount at the rate given on
  the line, else the day's; with no rate at all, or when it is less than that currency's smallest amount at the rate,
  it posts as before, marked **Posted Without a Rate**, and the accounts managers are told which lines and the Exchange
  Revaluation journal that corrects the account's own balance; an exchange revaluation's lines stay in the company's
  currency.
- A recurring journal or a reversal that cannot be made tells the accounts managers why, once: again only when the reason
  changes or the template or entry is changed. Notices go to the Accounts Managers of the record's company whose grant
  is current and who are members (not service or support accounts), or to the administrators when there is none. A
  settled journal's cancel, and the cancel of what it settled against, are refused with what to do instead (a reversing
  journal); a settle dated in no accounting period is refused.
- Where a line needs a rate and none is given, the day's is taken for the entry's day at each save and shown as **Day's
  Rate** (never copied); no rate is refused on the line's own rate. Amounts finer than their currency are refused when
  the entry is saved.
- `settle_line`'s `amount` is absent (all that is open) or a positive amount of the line's currency at its precision; a
  settle is dated the later of the two items' days, or today when later, and is refused in a closed period.
- Finance 0.11.1: a bank kept in another currency is matched against its journals, and lists them on its reconciliation
  statement, in its own currency; Make Journal Entry books a statement line on it in that currency, the other account
  balancing it.
- Upgrading: a process step calling an accounting operation waits after the upgrade, as after every ERP release; see
  Install in the README.

## ERP 0.40.0 and South Korea 0.1.0: a country described as a data file

A country whose VAT works the common way can now be three files and no Rust (docs/countries.md): a description
(`addons/countries/data/<code>.json`: rows, rates from a day, categories, reasons, who reverse-charges, accounts, and
the registration number as shapes and weighted-sum checks), a manifest and a package. `build.rs` makes a module for
each, and `ferrum_countries::all()` lists them; the thirteen coded countries are unchanged (their number check is now
`Number::Code`). **South Korea** is the first: VAT at 10% (Value-Added Tax Act article 30), exports at 0% (article 21),
exempt supplies (article 26), VAT paid by proxy on services from abroad by a company that ticks it (article 52), booked
as an expense; a ten-digit business registration number (shape only: the Act read gives no check digit); a VAT return
definition of ERP's own sums. Each fact cites the text read on 20 Nov 2026. The platform must list the `kr` module
when it pins this release.

## European Union 0.6.0 (eu 0.1.1): Intrastat figures

Items gain **Net Mass (kg)**, **Supplementary Units per Stock Unit** and **Country of Origin** (two capital letters).
The report **Intrastat** gives a company in a member state its dispatches and arrivals of goods with other member
states for a period: by partner country, commodity code, origin, nature of transaction (11, or 21 for a return) and,
on dispatches, the customer's VAT number, with invoiced value in the company's currency, net mass and supplementary
units, and the lines a declaration would lack (no code, no mass or units, no partner country). Delivery notes and
purchase receipts count, and invoices only when they update stock; services and cancelled documents do not. Whoever
may read delivery notes may run it. The national declaration files are not built (they wait for the platform's
documents over an app's rows).

## ERP 0.39.0 (inventory 0.1.1): carrier templates, and comparing carriers on one shipment

A **Carrier Template** (Inventory) holds a ready-made description of a carrier's calls and says which keys the
connection needs; it holds no secret. A new Carrier Connection that names a template and has no calls takes the
template's once; a person's edits afterwards stay. Get Rates takes an optional **carrier**: each carrier is asked on its
own request (one call, as before) and its offers replace only its own earlier ones, so a shipment holds several
carriers' offers side by side, each naming its carrier. Choose Rate takes the carrier too: choosing another carrier's
offer moves the shipment to that carrier, and the label is bought from it. The shipment desk has **Compare carriers**
(each enabled carrier of the company asked independently, its refusal shown beside the others' offers) and marks the
cheapest offer per currency. No carrier template ships in this release.

## ERP 0.38.0 (manufacturing 0.1.1): demand forecasts into planning

A **Demand Forecast** (Manufacturing) works out each item's expected monthly demand in a warehouse from what left it on
deliveries and stock-updating invoices (net of cancellations and returns), by a moving average, simple exponential
smoothing or a seasonal index on a level, in exact decimals (docs/forecast.md). Work Out the Forecast replaces its
lines and keeps any figure a person changed. A requirements run that names a computed forecast plans for each month's
figure less what open sales orders of that month already ask for, by item (unbucketed) or by month (bucketed, when the
forecast's warehouse is one of the run's); a forecast of another warehouse than an unbucketed run's is refused.

## ERP 0.37.0 (selling 0.2.2, buying 0.1.2): drop shipment

A sales order line marked **Supplier Delivers**, with its supplier, is sent by the supplier straight to the customer
(docs/drop-shipment.md). **Order from Supplier** makes a draft purchase order per supplier for what is not yet ordered,
shipped to the customer; submitting, cancelling, changing, closing or re-opening it recounts each sales line's
**Ordered from Supplier** under the sales order's row lock, so suppliers are never ordered more than was sold. The
purchase receipt records that the supplier shipped: no stock move, cost of goods sold debited and stock received but
not billed credited, and the sales line marked delivered; cancelling or returning it reverses both. The supplier's
bill clears what the receipt booked and puts any price difference in cost of goods sold. The customer is invoiced as
always; with Update Stock its drop-ship lines move no stock and are not delivered twice. Drop-ship lines are left out
of reservations, promises, both requirements runs, production plans (Manufacturing Operations), reorder levels
(Procurement), pick waves (Warehouse Management) and pick lists (Stock Operations); a delivery note may not deliver one. Add-on patches: Procurement 0.2.2, Warehouse
Management 0.4.1, Stock Operations 0.3.1, Manufacturing Operations 0.3.1.

## ERP 0.36.0 (selling 0.2.1, buying 0.1.1): purchase and sales agreements

A **Purchase Agreement** (Buying) or **Sales Agreement** (Selling) records items with an agreed quantity and price per
stock unit, valid between two dates (docs/agreements.md). An order line that names one takes its price (times the
line's unit factor; no price list or pricing rule applies) and counts against its quantity; what each line has
ordered is recounted from the submitted orders under the agreement's row lock whenever an order is submitted,
cancelled, changed, closed or re-opened, so two orders at once never draw past what was agreed. An order outside the
dates, for another party or company, in another currency, or on a closed agreement is refused. Create Purchase Order /
Create Sales Order makes a draft for what is left; Close and Re-open stop and resume drawing; an agreement that a
submitted order draws on cannot be cancelled. Each new action has a contract.

- The portal's reads by customer and supplier are declared in `reach_links` (SalesInvoice, PurchaseOrder,
  PurchaseInvoice): a merge moving them is an administrator's (K0-2).

## European Union 0.5.2: OSS VAT no longer posts to Deferred Revenue

The EU add-on made its OSS VAT account under the standard number 2150, which the standard chart already gives
Deferred Revenue: on a company with the standard chart the add-on found that account and posted OSS VAT to it, and
its e-invoices (EN 16931, Italy's FatturaPA, Poland's FA(3)) counted deferred revenue as VAT. OSS VAT Payable now
stands for 2153, a number neither the standard chart nor a member state's add-on uses (Spain's 2152 is the equivalence surcharge), and is made when a company is set up or its EU VAT
accounts are. Found by the test that a company made from a national chart is still taxed (erp-4).
## The Spanish, French, Portuguese and Romanian add-ons' patches: their statutory charts of accounts

A workspace that installs one of these add-ons finds the country's chart in a Company's Chart of Accounts: Spain's
Plan General de Contabilidad (Real Decreto 1514/2007), France's Plan comptable général (ANC regulation 2014-03),
Portugal's SNC Código de Contas (Portaria 218/2015) and Romania's Planul de conturi general (OMFP 1802/2014). Each is
a Chart of Accounts Template seeded with the add-on, built from the text the country's own authority publishes, read
on 19 November 2026 (the address and the day are in the template's notes), and not yet reviewed by an accountant. A
template maps every role ERP and its add-ons book to (erp-4), so a company made from it is taxed as before, on the
chart's own VAT accounts. A seeded template is made once per workspace: a later release does not rewrite a copy.

- Rows: the groups, subgroups and three-digit accounts the text lists, and the longer accounts a role needs: 300 to 500
  rows each, not the full chart. Where a chart has no account for a role, one was added and the notes say so.
- Spain 0.2.2, France 0.2.1, Portugal 0.4.1, Romania 0.3.2. Belgium, Germany, Mexico and China ship none yet: their
  sources could not be read or used on the day (docs/charts.md).

## ERP 0.35.0 and the country add-ons' patches: chart of accounts templates, and accounts found by their role

A company's accounts can now be made from a **Chart of Accounts Template** (a new record, Setup menu) chosen when the
company is created; without one, the standard chart as before. Each template account says which standard account it
**stands for** (Account's new Stands For), and every look-up of an account by the standard chart's number goes through
`setup::standard_account`: on the standard chart by number as always, on a template's chart by the role, never by a
number a national chart may use for something else. Add-ons make their own tax accounts with `setup::ensure_account`.
docs/charts.md lists the roles a template must map; a template that leaves one out is refused when saved.

- Company gains Chart of Accounts, which cannot be changed after the company is made. Create Chart of Accounts
  (renamed, now with a contract) adds the accounts of the company's chart it lacks, once.
- New accounts of the standard chart carry their own number as Stands For; existing ones are left as they are and
  still found by number.
- No national chart ships in this release. The add-ons whose look-ups moved: European Union 0.5.1, United Kingdom
  0.4.2, Canada 0.2.1, United States 0.3.2, India 0.9.2, Poland, Italy and Spain 0.2.1, and the countries engine's
  thirteen (United Arab Emirates 0.3.1, Australia 0.3.1, China 0.4.1, Indonesia 0.4.1, Japan 0.4.1, Mexico 0.3.1,
  Malaysia 0.5.2, New Zealand 0.4.1, Philippines 0.4.1, Saudi Arabia 0.4.1, Singapore 0.4.1, Thailand 0.4.1,
  Vietnam 0.4.1).

## ERP 0.34.0 (accounting 0.4.0, selling 0.2.0): operations other apps call instead of ERP's code

Assets, HR, Point of Sale and Commerce post to the ledger, Bookings and Helpdesk find a person's customer, and CRM
prices quotations by compiling against ERP's crate. Five operations now do the same through the gate, each an action
on the company with a contract (docs/contracts.md, "Operations through the gate"); an app declares them under `uses:`
and calls them with `Kernel::call_tx` in its own transaction. Nothing existing changes: the engine modules stay for
the apps that still use them.

- `accounting.company.post_entry` `{posting_date, source_entity, source_id, source_number?, memo?, lines}` appends one
  balanced entry for a record of the caller's: every account a ledger account of the company, amounts in the
  company currency with no more decimals than it has, debits equal to credits, or nothing is written. Only an app's
  call (which runs as the system) posts: a person or an agent is refused. The app's key makes it once: a repeat is
  answered, the key with other lines is refused, racing calls make one entry. `compensate_with: reverse_entries`.
- `accounting.company.reverse_entries` `{source_entity, source_id, on?}` reverses what is not reversed yet, once.
- `selling.company.customer_for` `{name, email?, phone?}` → `{customer, created}`; `selling.company.customers_of`
  `{email}` → `{customers}`; `selling.company.price_document` `{document, side?}` → the document priced as an order
  of the company would be, nothing saved.
- The accounting package is 0.4.0 and selling 0.2.0, the versions a caller's `uses` names (`^0.4`, `^0.2`).

## Finance 0.11.0: bank feeds through a connection's pull

An administrator describes a bank's or an aggregator's API once as a connection (docs/bank-feeds.md has a worked
description with a placeholder host); its pull writes each transaction as a **Bank Feed Line** (a new entity, as the
system: people only read and delete them), and Finance turns it into a submitted bank transaction of the bank account
whose new Feed Connection and Feed Account Reference name it, in the same transaction. No provider is named in code.

- **Once.** A feed line is unique by connection and provider's id; the transaction's hash is the provider's id as the
  bank's reference, so a line a statement file already brought (camt's `AcctSvcrRef`, OFX's `FITID`) is marked
  Duplicate and nothing is added.
- **Automatic bank rules** apply to fed lines as to imported ones.
- **Waiting lines.** A line for an account not linked yet waits; `finance.bank_account.take_feed_lines` (the bank
  account's Take Feed Lines button) takes up to 500, each in a savepoint, and says how many are left.
- A bank account's feed fields are both given or neither, and no two accounts share them. README: the bank row's
  footnote says what is there; the roadmap line is reworded, not ticked.

## Finance 0.10.0: bank rules book a line no entry in the books explains

A **Bank Rule** (Finance menu, a new entity) says what to book for a statement line with no voucher: lines of one bank
account or all of a company's, money in or out, a text the line contains, a pattern (a regular expression, any case,
at most 300 characters), an amount range; and a journal to an account (with cost centre and project) or a payment
from a customer or to a supplier (settling their oldest invoices or kept as an advance). The lowest priority that
fits wins, then the name.

- **Three ways to apply one.** `finance.bank_transaction.apply_rule` (write on the line; the entry is made and
  submitted as the caller, so their rights on journals and payments count) books one line; `finance.bank_account.
  apply_rules` books a list of lines, all or none; a rule marked automatic is applied as lines are imported, each in
  a savepoint: one it cannot book (a closed period, a missing right) is left to reconcile and listed in the import's
  new `rule_failures`, and the import goes on (`ruled` counts the others).
- **An exact match always wins.** A rule is offered, and applied, only for a line no entry in the books matches
  exactly within 30 days: booking it would count that money twice.
- **Once.** The line is locked while it is booked; a second booking waits, then finds it reconciled.
- **The workbench** gains a contract, and each line the rule that would book it (`rule`): a "Rule: …" badge, a Rule
  tab with "Book by this rule", and "Apply rules (n)" beside the exact matches. An import's toast says how many rules
  booked; lines a rule could not book are listed in the dialog. `ui/dist` rebuilt.
- Bank Transaction gains Booked by Rule.

## Finance 0.9.0: bank statements from CAMT.053, CAMT.052, MT940 and OFX files, read by formats that are records

A statement used to come in only as a CSV whose columns were mapped on every import. Now a **Statement Format**
(Finance menu, a new entity) says how a bank's file is read, and Finance has three readers that know no standard:
Delimited (rows of columns), Markup (XML, or SGML whose leaf tags are not closed) and Tagged (lines that start with
`:TAG:`). Four formats ship as seed records: ISO 20022 statement (camt.053), ISO 20022 account report (camt.052),
SWIFT MT940, and OFX and QFX. A bank's own CSV is described once and set on its bank account; a bank's variant of
a standard is a changed or added record, not a release. docs/statement-formats.md describes every key.

- **Two operations in place of one.** `finance.bank_account.preview_statement` (a query, `read` on the bank
  account) answers what an import would do, nothing saved; `finance.bank_account.import_transactions` (`write`, and
  Bank Transaction create and submit) stores every new line as a submitted bank transaction, or nothing. Both take
  `{text, format?, inline?}` and have contracts. The old `csv`, `mapping`, `date_format`, `decimal_comma`,
  `delimiter`, `header_row` and `dry_run` parameters are gone: columns chosen by hand are `inline`, a Delimited
  reading as JSON. The format used is the one named, then `inline`, then the first enabled format whose `sniff` fits
  the text, then the account's own (Bank Account's new Statement Format field).
- **A line is stored once.** A line with the bank's own reference (camt's `AcctSvcrRef`, MT940's `//` reference,
  OFX's `FITID`, kept in Bank Transaction's new Bank's Reference field) is that reference on the account, from any
  file in any format; a line without one is its content, as before. The unique key on the bank account and the
  line's hash is unchanged: a file imported twice, or by two people at once, adds each line once.
- **Another account's statement is left out.** When the file names its account and the bank account has an IBAN or
  number, other accounts' statements are left out and counted; a file only of them is refused, naming the account
  masked.
- **Untrusted text.** At most 5 MB and 10,000 lines; a Markup file nested deeper than 64 levels or not well formed is
  one error; no DTD or external entity is read; patterns are linear-time, at most 500 characters and 1 MB compiled;
  descriptions and references are cut to their fields.
- **The import dialog** reads any of these files, says "Read as" the format that fits, offers the others and "CSV,
  columns chosen here", and falls back to the column mapping when nothing fits. `ui/dist` rebuilt.

Known ceiling: a line first imported from a CSV without the bank's reference and later from a file with it is not
recognised as the same line.

## ERP 0.33.1, United Kingdom 0.4.1, India 0.9.1, Malaysia 0.5.1, Romania 0.3.1, Procurement 0.2.1, United States 0.3.1: a request delivered twice is not sent twice

The outbox delivers each request at least once: again when an attempt fails, and again, even after the connector
finished, when the server handling it stops mid-event. Six connectors sent again on such a repeat. Nothing another app
calls changes: ERP's own add-ons were the only callers of `submission::record`, now `record_while`. The add-ons' releases: United Kingdom 0.4.1, India 0.9.1, Malaysia 0.5.1, Romania 0.3.1, Procurement
0.2.1, United States 0.3.1.

- **What could happen.** A VAT return filed with HMRC and delivered again was posted again; HMRC refused the
  duplicate, and the refusal was recorded over the receipt: the return showed Failed while HMRC had it. A cancelled
  e-invoice or a made e-way bill asked of the IRP again was refused, and the invoice went back to Generated (or the
  e-way bill to Failed) while the IRP had done it. MyInvois took a second document for a validated invoice, which went
  back to Submitted; ANAF got an invoice twice, and Validated went back to Uploaded. A supplier got a request for
  quotation's mail twice. A void was posted to AvaTax twice.
- **What prevents it now.** Every connector sends nothing for a document whose answer is recorded, and records an
  answer only while the document still waits for it (`submission::record_while`, the record locked), so a success is
  never written over. Just before a call it asks whether an earlier delivery began it (`submission::first_call`, the
  platform's `outbox::first_time` in a transaction of its own; none is open across a call). When one did, it asks the
  receiver what became of it instead of sending again: HMRC for the return by its period key; the IRP for the e-invoice
  and the e-way bill by the invoice's IRN; LHDN for a document's status; AvaTax for the transaction by its code. A new
  e-invoice still relies on the IRP's own key (2150) and an AvaTax commit on createoradjust by the invoice's code.
- **Where the receiver cannot be asked, a person decides.** A MyInvois submission or an e-Factura upload whose answer
  was lost is not sent again: the invoice stays Pending, saying it may have reached the receiver. For Romania, Record
  ANAF's Answer takes its upload index from ANAF's messages, and Upload to e-Factura Again, when ANAF does not have it,
  queues one new upload as a request of its own. Record ANAF's Answer now writes only while ANAF's answer is awaited
  (Pending or Uploaded, `record_while_tx`): it used to write over any status, Validated too. For Malaysia,
  two new actions on a Pending invoice: Record MyInvois's Answer takes what the portal shows (the document's UUID and
  Valid with its long ID, which makes the validation link, or Invalid with LHDN's reasons) and records the invoice as
  LHDN left it; Submit to MyInvois Again, when the portal does not have it, queues one new submission as a request of
  its own (the earlier one's repeats still send nothing). Both record only over Pending (`record_while_tx`, in the
  action's transaction) and are refused on an invoice in any other status. A request for quotation's mail is not sent
  again: the invitation is Failed, saying it may have been sent, and the buyer sends it again (Send, for that
  supplier). This also applies after a call that failed and may have reached the receiver.
- **A failure that certainly did nothing is retried by itself.** When a call could not connect at all, failed before
  its request was made (its token, its client), or was answered "not accepted" (429 from every provider; MyInvois's 401
  for a refused token; AvaTax's 404 for a void with no transaction), the connector gives its claim back
  (`submission::failed_call`, the platform's `outbox::give_back`) and the ordinary retry sends it again, with no
  person and without asking first. A timeout, a 5xx, MyInvois's 422 (also "duplicate within ten minutes") or anything
  after the request may have gone keeps the claim. `submission::never_sent` is the one test of a connection error:
  a connection never made, not a timeout once connected. A request for quotation's mail stays as it is: the platform's
  mailer reports every delivery failure alike, so none is certain.
- **India's sign-in holds no transaction.** The company's IRP session used to be made while a transaction and an
  advisory lock were held for as long as the IRP took. Now the replica that signs in marks the company as signing in
  for a minute and commits; another that needs a session meanwhile is told to try again.

No real portal was called: each case is tested against the suites' stand-ins.

## ERP 0.33.0 and every add-on's next minor release: upkeep is one workspace's

Needs platform 0.4.0 (Ferrum's app API with upkeep of one workspace, its `docs/app-contract.md`, *Upkeep*): every
manifest here now says `platform: ">=0.4.0, <0.5"`. No interface change. The add-ons' releases: Canada 0.2.0, Germany 0.2.0, European Union 0.5.0, Finance 0.8.0, United Kingdom 0.4.0, India 0.9.0, Manufacturing Execution 0.3.0, Manufacturing Operations 0.3.0, Procurement 0.2.0, Quality 0.3.0, Stock Operations 0.3.0, United States 0.3.0, Warehouse Management 0.4.0, Belgium 0.2.0, Spain 0.2.0, France 0.2.0, Italy 0.2.0, Poland 0.2.0, Portugal 0.4.0, Romania 0.3.0, United Arab Emirates 0.3.0, Australia 0.3.0, China 0.4.0, Indonesia 0.4.0, Japan 0.4.0, Mexico 0.3.0, Malaysia 0.5.0, New Zealand 0.4.0, Philippines 0.4.0, Saudi Arabia 0.4.0, Singapore 0.4.0, Thailand 0.4.0, Vietnam 0.4.0.

- **`maintenance(k, tenant)` does one workspace.** The platform now keeps a row for each workspace with one of an app's
  packages and runs the app's upkeep for it about once a minute, on whichever replica has a slot free, in place of one
  replica going through every workspace in turn under the app's lock. ERP's, Finance's, Procurement's and Warehouse
  Management's upkeep no longer list workspaces (ERP every active one, Finance and Procurement by `installed_package`,
  Warehouse Management by its managed warehouses): Warehouse Management asks whether the workspace manages one. ERP
  still does its steps only where the workspace keeps the books. Every other add-on's upkeep was nothing and stays so.
- **A failing step is returned.** ERP, Finance and Procurement log a failing step and run the others, as before, and
  now return the first failure: the platform keeps it on the workspace's row for its administrators
  (`GET /api/admin/upkeep`). ERP used to log and return nothing.
- **Stored value's SQL is in the accounting package's one file.** `packages/accounting/sql/002_stored_value.sql` built
  a unique index on `e_stored_value_account`, a table it does not make, in a file after the package's first, which
  the platform's `scripts/window.py --app` refuses as holding writes on a table with rows. Its statements now end
  `001_ledger.sql`, the file that runs against the tables the schema sync has just made, as every other package keeps
  one file. The accounting package's SQL changes: a database an earlier build made is made again from empty.
- **The journal's partitions, once a day on a replica.** They are the whole installation's: the first workspace's
  upkeep each day on a replica makes sure of the year before to the year after (`ferrum_ensure_journal_partitions`, which
  makes each year with the platform's `ferrum_create_partition`, as 0.32.3 does), under the same transaction lock as
  before, and a replica that does not get the lock tries again at the next workspace's turn.

For other apps and tests: a suite that called `ferrum_app_erp::maintenance(&k)` at boot "for the partitions" drops the
call (the accounting package's SQL makes them when the schema syncs); a call for a workspace passes it,
`maintenance(&k, tenant)`.
## ERP 0.32.3: a dump of the database holds the journal's lines

The accounting package's SQL changes (`001_ledger.sql`): a database an earlier build made is made again from empty. It
needs the platform's `ferrum_create_partition`. Nothing another app calls changes.

- **A dump no longer leaves out the general ledger.** The journal's yearly partitions (`journal_line_y2026` and its
  neighbours) were made with row-level security forced and no policy of their own. Read through `journal_line` the
  lines were there, but a partition read by its own name showed nothing, even to the system, and that is how a dump
  reads it: `deploy/dump.sh` of a database with a posted invoice restored with `journal_line` empty. The years are now
  made with the kernel's `ferrum_create_partition`, which gives each the journal's policy, and the first ones are made
  after the journal has it. `tests/dump_it.rs` dumps and restores the books and counts every partition's rows.

## ERP 0.32.2, India 0.8.1: its interface rebuilt on today's kit, India asks for the platform that reads its setting

Patches: nothing another app calls changes.

- **The Customize page no longer offers the change-set export and import.** The platform removed
  `/api/customize/export` and `/api/customize/import`, and the interface is rebuilt on Ferrum-Frontend `5e2661f`,
  whose kit dropped the two buttons. Customizations travel in packs.
- **India's manifest asks for the platform that reads operator settings.** India declares `irp_hosts`
  (`FERRUM_IN_IRP_HOSTS`) under `operator_settings`, which the platform reads from 0.3.9, while its manifest still
  said `platform: ">=0.3.8, <0.4"`. It now says `">=0.3.9, <0.4"`, as the platform's app check requires.

## ERP 0.32.1, United Kingdom 0.3.2, Romania 0.2.2: the sign-in callback pages escape what they show

Patches: nothing another app calls changes.

- **HMRC's and ANAF's callback pages no longer run a link's script.** When the sign-in came back with an error, the
  United Kingdom's Making Tax Digital callback and Romania's ANAF callback wrote the address's `error_description`
  into the page as it came, so a signed-in person who followed a crafted link ran that link's script on Ferrum's
  address. Both pages now escape their title and text with the kernel's HTML escape: the words show as words.

## ERP 0.32.0, India 0.8.0, Finance 0.7.2, Stock Operations 0.2.2, Manufacturing Operations 0.2.2, Warehouse Management 0.3.4: FIFO below zero, the workspace's day, the IRP's hosts

The inventory package's SQL (`stock_move`) and the Warehouse Management add-on's (`wms_position`) change: a database
an earlier build made is made again from empty. `ledger::reversal_point` and `reservation::held` take the context in
place of the tenant: Point of Sale passes `hc.ctx` instead of `hc.ctx.tenant` at its three calls of
`ledger::reversal_point` (`src/closing.rs`, `src/invoice.rs`, `src/session.rs`). Nothing else another app calls
changes.

- **A FIFO receipt into negative stock covers the shortfall at its own cost.** With negative stock allowed, a FIFO
  issue beyond what was on hand left no layer for what it was short, and the next receipt opened a layer for its whole
  quantity: from then on the layers held more than was on hand and later issues were costed from units that were
  never there (5 in at 10, 8 out, 10 in at 12 left 7 on hand and a layer of 10). A receipt now covers what is short
  first, at its own cost, and only the rest opens a layer; the difference from what the shortfall left at goes to the
  stock adjustment account (a move of value alone in the stock ledger and an entry, both the document's
  `StockValueAdjustment`). The receipt's own move and `Posted` keep its value, so callers book as before and a bill
  clears Stock Received But Not Billed at what came in. Cancelling such a receipt makes the covered units short again
  and takes the difference back, while no other document has moved the item in that warehouse since; after that it is
  refused ("has moved since this receipt covered what was short"), as a receipt whose layer was used already is: a
  return sends the goods back instead. A stock count with a valuation rate from negative FIFO stock closes the
  shortfall at what it holds first, so the count is one layer at its rate. Moving average is unchanged.
- **Today is the workspace's day, not UTC's.** Stored value issued, adjusted, transferred, reversed and paid out on
  the UTC day; the daily upkeep ran journal templates, cheque reminders, deferred lines' month end and stored value
  expiry on it; a document cancelled after its month was closed was reversed on it; an order's hold lasted to it; and
  the Warehouse Management add-on dated a receipt into its bins on it. East of UTC the first hours of a day were dated
  the day before, west of it the evening the day after. Each now takes the workspace's day.
- **India's IRP is called only at NIC's and the GSPs' hosts.** A company's IRP API Address could name any host, and
  its client id and secret, API user and password went there. It is now held to NIC's sandbox and production API
  hosts and the GSPs India knows (Vayana, TaxPro), and to hosts the operator adds in the new operator setting
  `india.irp_hosts` (`FERRUM_IN_IRP_HOSTS`, separated by commas), when it is saved and again before anything is sent,
  on a development server too (whose test doubles' hosts its operator adds). A company whose GSP is another must have
  the operator add the GSP's host first.
- Finance, Stock Operations and Manufacturing Operations call `ledger::reversal_point` the new way.

## ERP 0.31.0, Finance 0.7.1: six money faults, each shown failing first

The accounting and inventory packages' SQL and buying's Purchase Invoice change: a database an earlier build made is
made again from empty. `ledger::allocate` and `ledger::unallocate` take the kernel first. No interface change.

- **A posting needs an accounting period.** The database refused a posting into a closed month but let in one on a
  day no accounting period holds, so a date typed as 2062 for 2026 posted into a year no close can lock. It is
  refused now ("no accounting period contains 2062-01-01: make the fiscal year it falls in first"). A new company
  comes with its current fiscal year, by its own Fiscal Year Starts In, and ERP's upkeep makes each company's next
  year 30 days before it is needed, from the day after its latest year and as many months long, so the books do not
  stop at a year's end; a company with no year is left alone. Make the years before the first (for opening
  balances) yourself. An app whose suite posts on a day outside its company's current fiscal year makes that year
  first.
- **A payment in the company's own currency books no exchange difference.** A payment booked whatever its lines
  left to exchange gain or loss, in one currency too: 99.995 rupees received with 0.005 of bank charges against an
  invoice of 100 booked a gain of 0.01. In the company's own currency there is none now; in another currency, what
  is left is the exchange difference, as before. A payment that does not add up is refused when it is saved,
  saying where and by how much: a figure finer than its currency's places, on its field ("99.995 has more decimal
  places than INR is booked in (2)"), or allocations beyond the money and deductions ("allocations exceed the paid
  amount and deductions by 1 INR"). One whose lines still do not balance when it is posted (an item another app
  opened through the engine at a base that is not its amount) is refused as unbalanced, never balanced with an
  exchange difference.
- **Settling an item keeps its invoice in step.** `ledger::allocate` and `ledger::unallocate` mirror the item's
  outstanding amount and status onto its invoice themselves, so a caller that did not (Commerce's refund of a credit
  note) no longer leaves an invoice showing money it does not have. Both take the kernel first:
  `ledger::allocate(k, tx, ctx, company, item, payment_entity, payment_id, on, amount, base_amount)` and
  `ledger::unallocate(k, tx, ctx, payment_entity, payment_id, on)`, which answers each item once. Commerce
  (`src/payment.rs`, `src/refund.rs`) and Point of Sale (`src/closing.rs`) pass `hc.kernel` before `hc.tx`; their
  own `flow::sync_invoice_outstanding` after these calls is no longer needed.
- **Reversed once, by the database.** Two reversals of one journal entry, allocation or stock move made at the same
  moment, in two transactions, both went through. `reversal_of` is unique on `journal_entry`, `allocation` and
  `stock_move`, and the second is refused.
- **A supplier's bill is entered once, by the database.** Purchase Invoice's unique key on the supplier and
  Supplier Invoice No, over drafts and submitted invoices, replaces the lookup that two clerks at once both passed.
  A bill entered again is refused with the key's message ("another Purchase Invoice already has this Supplier and
  Supplier Invoice No"), no longer a field error on the number.
- **No hash that nothing checks.** `journal_entry.entry_hash` and the hashing behind it are gone: nothing read,
  chained or verified it.
- Finance's payment allocation and advances call the engine as above and leave the invoices' outstanding to it.

## ERP 0.30.4: a new card's code typed in another app

No database or interface change.

- **Another app hands ERP a new card's code the way ERP keeps one typed on its own records.** Since 0.27.0 a code
  typed on a sales invoice's line waits in `stored_value_typed` under a one-time handle, and the line keeps only the
  handle and the last four characters; but an app that takes the code first (Point of Sale, at the till) had no way
  to have it kept like that, so it wrote the code's hash onto ERP's line itself, in the old form, and the submission
  refused it ("the code typed for ••••0001: is no longer kept"). `stored_value::typed` takes such a code (and PIN):
  it answers the account the code names, to top up, or keeps the code for the new card and answers its handle, which
  the app keeps in place of the code and passes on as the line's or the refund's `stored_value_secret`; the
  submission opens the card once. `stored_value::forget` lets a kept code go when the app's draft no longer holds it.

## ERP 0.30.3, Malaysia 0.4.0, Singapore, Indonesia, Thailand, the Philippines, Vietnam, Saudi Arabia, New Zealand, Japan, China 0.3.0: ten countries' returns as definitions

No database or interface change in ERP. The ten add-ons need ERP 0.22 (tax return definitions) or later; each loses
its Rust report (`sg_gst_f5`, `my_sst02`, `id_spt_masa_ppn`, `th_pp30`, `ph_2550q`, `vn_01_gtgt`, `sa_vat_return`,
`nz_gst101a`, `jp_consumption_tax`, `cn_vat_return`) and seeds a Tax Return Definition in its place.

- **A payment whose early-payment discount takes tax back takes turns with filing.** The tax ledger counts such a
  payment on its day, but only invoices were held while a return of their period was worked out and refused once it
  was filed: a payment dated in a filed period changed what the books said of the filed figures, and cancelling one
  took back tax the return had counted. It now holds its month as an invoice does and is refused in a filed period;
  a payment whose discount takes no tax back is untouched.
- **Ten countries' returns are definitions their add-ons seed**, worked out, adjusted, filed and drilled into like
  India's and Ireland's: Singapore's GST F5, Malaysia's SST-02, Indonesia's SPT Masa PPN, Thailand's PP.30, the
  Philippines' 2550Q (quarterly), Vietnam's 01/GTGT, Saudi Arabia's VAT return, New Zealand's GST101A, Japan's
  consumption tax return and China's VAT return. The form's boxes keep their codes and labels and are formulas over
  boxes that sum the tax ledger. Malaysia, Indonesia, Vietnam and China let a return's box name their own categories.
  Each was compared box by box with the Rust return on the same documents; two differences, both where the Rust
  return was wrong:
  - an early-payment discount that takes tax back now lowers the boxes it belongs to on the payment's day, in every
    country, as the books and the tax summary already did;
  - Vietnam's exempt sales are in [26] and [34]: the Rust return mistook their exemption reason ("Not subject to
    VAT") for the mark of a line on a row its category is not on, and left them out.
- Australia's, the United Arab Emirates' and Mexico's returns stay in Rust: a definition cannot yet sum an invoice's
  grand total, choose boxes by the company's emirate, or count tax when it is paid.
- ERP's suites and documents name the company's capabilities by the package that adds them, as the platform now
  lists them: `selling.company.availability`, `selling.company.price_lines`, `inventory.company.scan`.

## ERP 0.30.2, Warehouse Management 0.3.3, Manufacturing Execution 0.2.6

Need the same platform as before. No database change. Interface only, each `ui/dist` rebuilt with Ferrum-Frontend `06bd1a2`.

- ERP's page starts through the frontend's `mountApp`, with the same 30 seconds of freshness and the same portal pages.
- The two routes to the screens apps no longer have (`apps/:app/settings`, `x/:app/:page`) are gone from Warehouse
  Management's and Manufacturing Execution's interfaces; they start by their own code, as they keep 5 seconds of
  freshness where `mountApp` fixes 30. The interface lint has no baseline file in any of the three.
- The sidebar's list of ERP's packages no longer names India's: that package has no modules, so the entry did nothing.

## ERP 0.30.1, European Union 0.4.1, India 0.7.3, United Kingdom 0.3.1, United States 0.2.1, Malaysia 0.3.1, Singapore, Australia, New Zealand, Japan, United Arab Emirates 0.2.1, Belgium, France, Italy, Poland, Spain 0.1.1, Romania 0.2.1: one way to send a document outside

No database or interface change: every channel keeps its fields, actions, topics and statuses.

- **`ferrum_app_erp::submission`**: what a document sent to a receiver outside goes through, for every channel. A
  `Channel` names its fields (`<prefix>_status`, `<prefix>_error`), its topic and the statuses in which the receiver
  has the document; the engine marks the document Pending and queues what the channel built (`queue`), refuses sending
  again and cancelling while the receiver has it (`sendable`, `refuse_cancel`), refuses an answer for a document not
  waiting for one (`waiting`), records the answer (`record`), and records a connector's answer in a transaction of its
  own (`submission::record`). Each add-on keeps only what is its own: the document it builds, the connector that talks
  to its receiver, and how it reads the answer.
- **One Peppol sender**: the EU's and the PINT countries' (Singapore, Australia, New Zealand, Japan, the United Arab
  Emirates) both queue through `ferrum_eu::ubl::send_peppol` and record through `record_peppol`, each on its own fields;
  the access point's event now carries the profile for the EU's invoices too.
- On the engine: Belgium's, France's (PA), Italy's (SDI), Poland's (KSeF), Romania's (e-Factura), Spain's
  (VERI*FACTU), Malaysia's (MyInvois), India's (e-invoice and e-way bill), the United Kingdom's (MTD return) and the
  United States' (AvaTax) channels; the seven copies of the refuse-cancel guard, the ten copies of the hook's save and
  the five of the connector's are gone.

## ERP 0.30.0: the base names no country in its layouts, chart or manifest

Seven documents gain a read-only Tax Registrations field; no interface change. ferrum-app-hr's suite looks the chart's
TDS Payable up by name: it is Withholding Tax Payable now.

- **Every layout prints the registrations the countries' add-ons give.** ERP's nine print layouts read India's
  fields (`in_gstin`, and `in_address`, `in_city`, `in_pincode` where the letterhead was empty): seven printed a GSTIN
  and no other country's registration. A layout now prints the document's `tax_registrations`, which ERP keeps on a
  draft through its localization seam (`Localization::tax_ids`), each under the label its country gives: the seller's
  and the buyer's on a sale and on a purchase (deliveries, receipts and orders included: the company sells on a sale and
  buys on a purchase), the company's and the party's on a payment, the company's on a journal and a stock entry. The
  letterhead's address is the company's letterhead fields. India's own sales invoice layout is unchanged.
- **The standard chart's withholding accounts are Withholding Tax Receivable (1152) and Withholding Tax Payable
  (2132)**, for every company; India's TDS categories book to 2132 as before.
- **ERP's manifest no longer opens India's records**: they open where every other country's do, in the records of the
  app they belong to.

## ERP 0.29.1, India 0.7.2: four faults, each shown failing first

No database or interface change.

- **Two carrier upkeeps at once ask the carrier once.** Every replica runs the upkeep: one that listed a due shipment
  while another was tracking it waited for its lock and then asked the carrier again. A shipment is now taken still due
  under its lock (`skip locked`): one another upkeep is tracking is left to it, one tracked a moment ago is not due.
  Track on a shipment still asks the carrier each time.
- **Filing a tax return and an invoice of its period take turns.** An invoice whose check passed before a return was
  filed landed in the filed period, counted by no return. An invoice being submitted or cancelled now holds its month
  (shared) to its end, and a return being worked out holds its period's months alone (an advisory lock per company and
  month: there is no row every posting and every return share). A return filed while an invoice of its period is being
  submitted waits for it and counts it; an invoice submitted while its return is being filed waits, then is refused.
- **A default tax template whose condition cannot be worked out for a document is said, not passed over.** A
  condition that compiles but fails on the document (a field it does not have, unlike values compared) counted as "does
  not apply", leaving the document untaxed. The document is now refused, naming the template, as for a condition that
  does not compile. Each engine takes both failures one way: a pricing rule's applies to no one, a tax template's
  refuses the document.
- **India's rules are for companies in India** (India 0.7.2). A company that named no country was taken as Indian: in a
  workspace with India beside another country, such a company got India's GST accounts and its default 18% GST
  templates. Only a company whose country is India (country code IN) gets them now, as with every other country's
  add-on. A company made for India must say so (the platform's demo company names none).

## ERP 0.29.0, Finance 0.7.0, Quality 0.2.0, Portugal 0.3.0, Germany 0.1.1, Manufacturing Execution 0.2.5, Warehouse Management 0.3.2: one way for each thing, nothing kept for data that never shipped

Nothing is installed, so what carried older data or an older way forward goes. Every package's SQL changed: a database
an earlier build made is made again from empty.

- **Each package's SQL is the schema it builds**, one file per package (accounting two: its journal, and stored
  value's own ledger). What later files added to or replaced in an earlier one (finance books, the project and
  dimensions indexes, the period guard that takes its period's row for share) is in the file that creates it; the
  files that moved or redacted older data (returns made before 0.15.0, stored value's 0.20.0 logs and 0.27.0 codes)
  and the two declared backfills (an instrument's party, a payment run line's supplier email) are gone.
- **A stored value code typed on a record is kept one way**: `handle:hint`, its hashes waiting in
  `stored_value_typed`. A record holding its own hashes opens nothing.
- **Carriers**: a call's templates read the connection's inputs (`inputs.to.city`, `inputs.shipment.packages`,
  `inputs.rate.id`), as every connection's templates do; the bare names (`to.city`) they could also read are gone,
  and `docs/carriers.md`'s two examples read the inputs. A description whose inbound `auth` is not `token` is refused
  when the carrier is saved: `hmac` was accepted and checked nowhere (such a carrier got no inbound address, so its
  tracking calls were all refused). The upkeep no longer moves carriers onto connections (each is on its own from its
  first save), and Refused Inbound Calls is gone (the connection counts them).
- **Receivables by Installment Due Date is the receivables report broken down** (Finance): the same items, credits
  included (a credit note or a payment not yet set against anything is a row of its own), the same total, and
  `truncated` when the report is cut short; it dropped credits, rounded each installment apart and stopped at 20,000
  rows without saying so. Both read `reports::open_items`.
- **What is open in the company's currency is what the books hold**: the receivables and payables reports converted
  what was open again at the document's rate, so an invoice booked part by part (10.05 dollars and 10% tax at 1.5:
  16.60) showed 16.59. They now show its base less the base its settlements took.
- **Portugal's signing key is read from its vault alone**: `FERRUM_PT_SIGNING_KEY` is no longer read or copied in.
  An operator sets the key as Portugal's secret `signing.key` (`PUT /api/operator/secrets/pt/signing.key`, rule
  `reveal`).
- **Quality's inspection plans are gone**: nothing read them; which items are inspected, against which template, is
  the item's (Stock Operations).
- **Germany** is the EU member states' rules (`ferrum_eu_members::member`) with Germany's data, as every other member
  state is; nothing changes for a German company.

## ERP 0.28.3: one way to find or make a person's customer

- **`portal::customer_for(k, ctx, tx, name, email, phone) -> (Uuid, bool)`**, for the apps that bill a person
  (bookings, learners, patients, applicants, members, a signed-in shopper's first order), which each carried a copy:
  the oldest customer whose own email is the address (without one, whose own phone has the digits), never a disabled
  one nor a web shop's guest, else an Individual customer made with the caller's rights. A lock per workspace and
  address, held to the end of the caller's transaction, makes two calls at once for one address make one customer,
  which only Bookings' copy did. A contact's email is not matched: it names someone acting for a customer, often their
  employer. Listed in the contract; no database or interface change.

## ERP 0.28.2, Finance 0.6.4: what is settled leaves nothing behind, closing waits for what is being posted, a broken tax condition is said

Three faults found in the first round, each shown failing first. One new package SQL file (accounting
`011_period_guard_lock.sql`); `ledger::allocate` returns the base it took; no interface change.

- **A settlement that clears an item takes all it has left.** An invoice's base is its net's and each tax's rounded
  apart (16.60 for 10.05 dollars and 10% tax at 1.5), while its payment converted the whole (16.59): a fully paid
  foreign-currency invoice kept a unit on an item marked paid, and in receivables. `ledger::allocate` now takes all an
  item has left in the company's currency when a settlement clears what is outstanding, and returns the base it took;
  ERP's callers post it. A payment's unit goes to its exchange difference, a write-off's to the write-off account,
  Finance's allocations and advances to their exchange difference; unallocating gives back what was taken. A credit
  or debit note now books what its settlement of the original moves: at another rate than the original's (100 dollars
  invoiced at 83 and credited at 84), that is the exchange difference, which was left in receivables with no open item
  to explain it. Other apps calling `allocate` keep compiling; one that settles two items without a journal (Commerce's
  advances) should post the difference of the two bases it gets back.
- **Closing waits for what is being posted.** A posting checked its period without a lock, so one whose check passed
  before a month was closed still landed in it after the close, and a year's closing left such an entry's income and
  expense open in a closed year. A posting now takes its period shared (`for share`); closing a month waits for the
  postings being made into it, and the period closing voucher locks the year's months before it reads their balances.
- **A default tax template whose condition does not compile is said, not passed over.** Such a template was never
  chosen, so a document it should have taxed came out with no tax. Saving one is refused on its condition, as for a
  pricing rule, and a document that would have needed one already stored is refused, naming it.

## ERP 0.28.1, Finance 0.6.3: four faults, each shown failing first

From the cleanup audit, each reproduced by a test before it was changed. Payment Run and its lines gain a field each
(`rounds`, `round`); the Recognise Deferred action's answer gains `left`. No interface change.

- **A payment run's bank file holds one round's payments.** Pressing Make Payments again after a supplier failed made
  the file again from every line ever paid, under the same message id, and deleted the first: uploading the newest
  after the first paid the first round's suppliers twice, and a bank that refuses a repeated message id refused the
  new payments with them. A press that pays something is now a round: its lines carry it, its file (pain.001 or CSV)
  holds them alone under message id `<number>-<round>`, and the earlier files stay on the run. A press that pays
  nothing makes no file.
- **A pricing rule whose condition does not compile applies to no one.** It was taken as having no condition, so a
  typo in a customer or coupon gate (Commerce writes its coupon gate into the condition) gave the discount to everyone.
  Such a rule is now left out when pricing, whatever wrote it, and saving one is refused on its condition.
- **One document holds back no other in the upkeeps.** Deferred recognition stopped for every invoice of a workspace,
  every month, when one could not be recognised (its period closed, an account missing); stored value expiry stopped
  likewise when one account's posting was refused (its kind's income account frozen). Each invoice and each account
  now goes in a savepoint of its own: one refused waits for a later round, named in the log and in the accountant's
  Recognise Deferred message.
- **Conversions round as the company rounds.** A company that rounds half to even had its documents' base figures
  rounded so, but every other conversion into its currency rounded half up: an invoice of 10.10 dollars at 83.25 was
  booked at 840.82 and its payment at the same rate at 840.83, leaving 0.01 in receivables on a paid invoice. Payments
  (and what they settle, deduct or leave unallocated), transfers, returns settling their invoice, write-offs, opening
  invoices, journal lines in another currency, withholding on payment, and Finance's dunning charges, allocations,
  advances, revaluation and payment schedules now round through `ledger::round_as`. Nothing changes for a company that
  rounds half up, the default.

## ERP 0.28.0, European Union 0.4.0, United Kingdom 0.3.0, United States 0.2.0, Malaysia 0.3.0, Romania 0.2.0, Portugal 0.2.0: settings in the database, Portugal's key in its vault

Each needs platform 0.3.9 (Ferrum `22d082f7` or later), which reads apps' operator settings. No database or interface
change.

- **The add-ons' addresses are settings.** Each add-on declares what it reads (`operator_settings`): the European
  Union `eu.vies_url` and `eu.tedb_url`, the United Kingdom `gb.hmrc_url` and `gb.public_ip`, the United States
  `us.avatax_url`, Malaysia `my.myinvois_url`, Romania `ro.anaf_url`, Portugal `pt.certificate` and `pt.key_version` (1
  unless set). Each is kept in the server's settings table and read at each call, so a change applies on every replica
  within seconds; the variables still win through this release. A provider's address from the table is held to the
  provider's own hosts outside development, exactly as the environment's was (`providers::Provider::check`): a changed
  row cannot send a company's credentials anywhere else.
- **Portugal's signing key lives in Portugal's own vault**, as the installation's secret `signing.key`, revealed to
  Portugal alone (RSA, which the vault does not sign with) and sent nowhere. `FERRUM_PT_SIGNING_KEY`, while set, still
  wins and is kept in the vault once (under a database lock, so replicas starting together keep it once). With neither,
  Portuguese invoices are refused as before. A key that does not parse is refused without quoting it. Portugal takes
  its handle in its registration (`hooks.app("pt", …)`, as the server registers it).
- **Saving a carrier no longer makes ERP's keys in the workspace first, on a connection of their own**: the platform
  makes them on the vault's own connection wherever they are first needed (0.3.9), so the step is gone.

## ERP 0.27.1, India 0.7.1, United Kingdom 0.2.2, United States 0.1.2, Procurement 0.1.6, Romania 0.1.3, Malaysia 0.2.2: each reads its own secret fields with its own vault handle

- **Each app reads the secret fields its own package declares with its own handle on the vault**, in the same
  transaction as before, instead of the platform's reader that any app could use, which is deprecated: ERP a carrier
  connection's credentials, India a company's IRP credentials and session, the United Kingdom a company's HMRC client
  secret, tokens and sign-in state, the United States a company's AvaTax licence key and a supplier's TIN, Procurement
  the supplier portal's signing key, Romania a company's ANAF client secret, tokens and sign-in state, Malaysia a
  company's MyInvois client secret and token. None reads another app's field. People see nothing new; while the vault
  is closed these reads refuse plainly. Needs a platform with the vault's field reader (0.3.8 on the platform's main
  from cdec881). No database or interface change.
- **Each registers as itself to be given that handle**: `hooks.app("erp", &[], ferrum_app_erp::register)` (and
  `"india"`, `"gb"`, `"us"`, `"procurement"`, `"ro"`, `"my"`), as the server does. A test of another app that
  registers ERP or one of these with a bare `register(&mut hooks)` stops at boot ("a vault handle was asked for outside
  an app's registration"); one that reads their fields says they own their packages (`hooks.own`), as the server does.
- **Saving a carrier on a workspace whose vault keys were not made yet** failed with "current transaction is aborted"
  once the vault is open: its typed secrets made the workspace's key inside the save's transaction, and moving them
  into the carrier's connection, on another connection, waited on that key until its lock timed out. ERP's keys in the
  workspace are now made first, on a connection of their own, as the carrier is checked.

## ERP 0.27.0, India 0.7.0, United Kingdom 0.2.1, United States 0.1.1, European Union 0.3.1, Malaysia 0.2.1, Romania 0.1.2: calls outside only through the platform, nothing kept per server

- **Every call to a service outside goes through the platform's vetted client, for its workspace.** HMRC, AvaTax,
  MyInvois, ANAF, VIES and TEDB built HTTP clients of their own, which skipped the sandbox's check and the platform's
  address checks; the IRP and the carriers' label download used the vetted client without naming the workspace. Each
  call now goes through `ferrum_app_erp::providers`: a sandbox copy of a workspace is refused before any address is
  looked up, so it files no return, reports no sale and sends no e-invoice for the live company (the event waits,
  saying why), and every call is https to a public address, pinned, without redirects. `tests/outbound_meta.rs`
  reads the sources and fails on a client built any other way.
- **The providers' own addresses.** Each integration calls its provider's production host, or the provider's own
  test host where the company's mode chooses it, as before. `FERRUM_GB_HMRC_URL`, `FERRUM_US_AVATAX_URL`,
  `FERRUM_MY_MYINVOIS_URL`, `FERRUM_RO_ANAF_URL`, `FERRUM_EU_VIES_URL` and `FERRUM_EU_TEDB_URL` still stand in for those
  addresses in this release; outside development (`webhooks_allow_private`, which only the development and test
  configurations turn on) they are called only when their host is one of the provider's, so a changed environment
  cannot send a company's credentials elsewhere. Any other host is refused, saying which variable to unset: the
  invoice or return records it as its failure. HMRC's and ANAF's Connect check the sign-in page they send the browser
  to in the same way. A server that reached a provider through a proxy of its own at another address must reach it
  directly (or through an outbound proxy the network provides) from this release.
- **India: one IRP session for every server.** Each server kept its own IRP session in memory and signed in by itself.
  The session (its token, its session key and when it ends) is now kept on the company, sealed, in `in_irp_session`
  (the company shows only that one is kept), and made under a lock per company: a server that needs a new one while
  another is signing in waits for it and uses it. A token the IRP has forgotten is replaced once, whichever server
  finds it.
- **Stored value: a typed code leaves nothing usable on the record.** A card's code (and PIN) typed on a sales
  invoice's line or on a payment into new store credit was carried to the submission as its hash and the PIN's hash
  on the record (`stored_value_secret`), and a submitted invoice kept them; the PIN's hash gives the PIN back to anyone
  who tries every PIN. They now wait in `stored_value_typed` under a random handle, the record keeping only the handle
  and the code's last four characters, and the submission that opens the card takes them. A sealed field could not
  hold them: the platform keeps no secret fields on a document's lines, and a hook cannot set one.
- **United Kingdom: the server's public address for HMRC.** `Gov-Vendor-Public-IP` came only from `FERRUM_PUBLIC_IP`.
  It is now the address the server's public address (`PUBLIC_URL`) resolves to, when that is a public one, and is
  left out otherwise; `FERRUM_PUBLIC_IP` still wins in this release while it is set.
- **Upgrading.** Nothing to do. Package SQL `010_stored_value_typed_moved.sql` moves what drafts carried into the new
  table, so a draft from before still opens its card with its code and PIN, and clears the copies submitted and
  cancelled documents kept. The IRP signs in once more after the upgrade, and the session is kept from then on. A
  server of the release before, still running during the upgrade, keeps its own IRP session as it did; one that
  submits a draft saved by this release makes a card its code does not open (never one that opens without it), so
  finish the rollout before selling cards. Needs platform `>=0.3.8, <0.4` (`Kernel::outward`, `vetted_client_for`).
- **Tests.** The US, Malaysia and Romania suites' kernels are development ones, as the others' were: their fake
  services listen on a local address, which only a development server calls.
- **Later.** Portugal's producer key (`FERRUM_PT_SIGNING_KEY`, `FERRUM_PT_CERTIFICATE`, `FERRUM_PT_KEY_VERSION`) still
  comes from the environment, and the providers' credentials stay sealed fields on the company; both move when the
  platform's vault comes (the credentials into connections).

## ERP 0.26.3: the interface resolves a link's filter from the record

* **Pickers offer only the record's company's records in ERP's own screens.** 0.26.2 declared the filters; the interface built into it was older than the Frontend that resolves them, so a picker sent the filter unresolved and listed nothing. Rebuilt on Ferrum-Frontend 6d0bd1f. Nothing changes on the server. Found by a browser walk.

## ERP 0.26.2, Finance 0.6.2, Manufacturing Operations 0.2.1, Procurement 0.1.5, Stock Operations 0.2.1, Warehouse Management 0.3.1, MES 0.2.4: a link offers only its own company's records

Fault from the second browser walk: Store Settings could not be saved by following the form, because the warehouse
pickers listed every company's warehouses by bare name (four each of "Stores", "Finished Goods") and the save was
then refused with "belongs to another company". The same held for every link to a company's master.

- **Links limited to the record's company.** 164 link fields (warehouses, accounts, cost centres, number series, tax
  templates, fiscal years, bank accounts, workstations, promotions, stored value, payment instruments ...) on a record
  with a company carry `link_filters: {company: {from: company}}`, `{from: parent.company}` in a child table's row. An
  empty company means the filter does not apply, so a single-company workspace sees no change. Needs platform 0.3.6
  (`>=0.3.6, <0.4`), which reads `{from: ...}`; the add-ons Finance 0.6.2, Manufacturing Operations 0.2.1,
  Procurement 0.1.5, Stock Operations 0.2.1, WMS 0.3.1 and MES 0.2.4 changed likewise.
- **The company is in the list.** Every master that belongs to a company (Warehouse, Account, Cost Center, Tax
  Template, Number Series, Bank Account ...) shows it as a list column.
- **A test that walks the metadata** (`tests/company_links_meta.rs`) of every package and add-on: a link to such a
  master on a record with a company, without the filter, fails it, unless it is listed with a reason (none are).
- The hand-written "belongs to another company" checks stay; the platform's refusal now names the records and they
  can go later.

## ERP 0.26.1: desks say what they need

Faults from the first browser walk (the Create menu, the numbering form, three desks that offered a refused action).

- **Create menu and absent add-ons.** The shell lists every `shell.create` entry of an installed app and does not read
  the entry's `entity` (it hides nothing for a missing entity or add-on), and an add-on without a launcher entry of its
  own cannot contribute entries, so Payment Run stays listed in a workspace without Finance. The screen it opens now says
  which add-on brings it ("comes with the Finance add-on") and, for an administrator, links the app store; other people
  are told to ask one. Every desk's address and the sidebar rows already waited for the entity in the workspace's
  metadata; the entries keep their `entity` so the shell can hide them once it reads it.
- **Empty desks.** Payment run with no bank or cash account, tax return with no return definition, and promotions with
  none saved show what is missing and a link to where it is made, instead of a form or basket the server would refuse.
- **Routes tested as mounted.** The route table moved to `ui/src/routes.tsx`; a test mounts it and opens a new and an existing record of each desk entity and of one without a screen of its own (answers copied from a running server), failing on the loading state. ERP did not have CRM's fault: its desks send a new record to `/f/<Entity>/new`, which names the entity.
- **Numbering.** A new series is made on a form of the desk that offers each document kind by its label from the
  metadata (the plain form listed type names such as `SalesOrder`).

## ERP 0.26.0: one basket pricing for the server and the till

A till must price a basket offline exactly as the server does, promotions included; Point of Sale carried its own replay
of ERP's pricing to do it, which its browser could not run. The money logic now exists once.

- **`ferrum-erp-pricing`** (`pricing/`, pure: no database, no clock, no floats, no country) prices a whole basket from
  data: a line's unit (`unit_factor`), its price list price by day and unit (`list_price`), its pricing rule
  (`best_rule`), its rates for the tax rows (`line_tax_rates`), what lines come to before promotions
  (`before_promotions`), the promotions engine with the free items it adds, `ferrum-calc` for taxes, discount and
  rounding, and the tax summary per rate (`tax_summary`). `price_basket` puts them together in the server's order.
  The server's `pricing::calculate`, `promotion::apply` and the given-promotions check now call these pieces instead
  of their own copies: the existing pricing, promotion, tax and rounding tests pass unchanged; ERP 0.25's tax
  breakdown is kept only inside a unit test that holds the summary to it on 300 generated documents, and Point of
  Sale 0.7.1's replay only inside a test that holds `price_basket` to it on 400 generated baskets (it differs in one
  place, where the server was right: a free item now takes its pricing rule as the server's lines do).
- **A versioned snapshot.** `pricing::snapshot` builds what a till keeps (`schema` 1, written down in
  `docs/pricing.md`): the days it prices for, currency and rounding, tax rows with their labels, items with units and
  their own rates, the price list's prices in force on some of the days, pricing rules without a condition (a
  condition stays the server's), the promotions without a code or a first order, the walk-in customer, channel and
  place. A test prices five baskets through the server's draft and through the crate with a snapshot of the same
  records: line amounts, totals and promotions agree.
- **In the browser.** `priceBasket` (JSON in, JSON out). The workspace pins wasm-bindgen 0.2.129, the version
  Ferrum-Frontend's `@ferrum/calc` is built with, so one `wasm-bindgen-cli` builds both. `scripts/pricing-wasm.sh`
  builds it (local paths remapped) and prints the files' SHA-256 digests; `--check` prices 60 fixture baskets through
  the WebAssembly in Node and compares the answers byte for byte with what the native crate gives (the fixtures and
  their answers are kept in `pricing/tests/`, held by a native test).
- **Promotions an app applied, as a share.** With `given_promotions`, a line's `promotion_percent` as the app priced
  it is kept (the line carries the discount as ERP's own pricing would) instead of being cleared; lowering the price
  as before still works. The check against the promotion records is unchanged.
- **The Promotions Given report** reads every entity with promotions applied and a company, date, channel and
  conversion rate, not only sales orders and invoices: a till's sales are counted.

Not done: `price_lines` (the contracted query) still prices through the server's draft, not the crate; the browser
package `@ferrum/pricing` in Ferrum-Frontend (the files this script builds, committed beside `@ferrum/calc`). Seen and
left: a bundle that names one item in two parts can take more than that item's line (the engine counts the line twice).
## ERP 0.25.1: the screens 0.19.0 to 0.25.0 asked for

Eight desks in ERP's own interface, for server features that were only generic forms until now. Each loads when first opened, shows only where its package is installed and only to people who can read what it works on, and names no country, tax, form or currency: labels and choices are the server's (the localization seam, return definitions, withholding categories, templates). The server is unchanged.

- **Payment run desk** (`/e/PaymentRun/new`, `/desk/payment-run/:id`): filters, propose, review and edit the bills (discount, amount, instrument number, left out), the approval state where a policy is on, submit, make the payments once, the bank file, the remittance messages sent for each payment, each failed line with the server's reason and a retry that pays only what is not paid.
- **Stored value desk** (`/desk/stored-value`, `/e/StoredValueAccount/new`): find a card (balance, held, available, state, expiry, movements), issue, top up, hold for an order, release. A code and PIN are password boxes sent only to the kind's `prove` and `balance`, cleared as the call starts, and never in the address, a cache key, a toast or storage; a code the server makes is shown once.
- **Promotions desk** (`/desk/promotions/:id?`): a promotion's fields grouped (what it is, schedule, conditions, what it gives, limits, stacking) and changed where they stand; a test basket priced by the server's `price_lines`, saving nothing, with what the chosen promotion took; the Promotions Given report by promotion.
- **Tax return workbench** (`/e/TaxReturn/new`, `/desk/tax-return/:id`): a return definition and a period, boxes with how each is worked out, drill-down to the tax ledger documents behind a sum box, adjustments with reasons, the files the templates give, filing (which closes the period to invoices) and cancelling.
- **Withholding desk** (`/desk/withholding`): categories with dated rates and thresholds, the rate in force marked; a statement per party and period as a file; what is payable by category and the account it books to.
- **Shipping desk** (`/desk/shipping`, `/desk/shipping/:id`): parcels, rates, choosing one, buying the label once (disabled while sent, with the request's key), the label file, tracking, cancelling; carrier connections with the state of the platform connection each goes through and a link to Administration.
- **Planning desk** (`/desk/planning`): planned orders by period per item and warehouse, taken in bulk (what is left out is set to nothing) and made into orders; action messages; the promise-date check on an order's lines; reservations per line under the company's policy.
- **Numbering desk** (`/desk/numbering`): series per kind with template, gapless and default flags, the last number each gave, making one the default, and which series a document took.

Reaching them: a record that has a desk (payment run, tax return, shipment, promotion, MRP run) opens on it at its usual address, with the record's own form, actions and all, a tab away; the others answer the list page of their menu row (stored value accounts, withholding categories, numbering series, promotions, shipments, MRP runs), the plain list at `/l/<Entity>`. The Create menu offers payment run, tax return, stored value card and shipment. Menu rows are the existing ones, shown only to people who can read the entity.

Not shown, for lack of a route: the number a series gives next (the platform's counter has none; the last number given is shown), and the list of a stored value account's holds (only the hold a call returns is known; others are released by number). Words of the new screens are in English until translated.

## ERP 0.25.0: what other apps had to copy, numbering series, carriers through connections, secret proofs, approvals that ship

Follow-ups to 0.24.1 that other apps and the platform's connections asked for.

- **Promotions an app already applied.** `promotion::to_engine(&Doc, rate)` is public with a stable signature, with `engine_line` (a document line as the computation takes it) and `iso_weekday`, and `ferrum_erp_promotions::admits` (whether a promotion is in force at a moment): what Point of Sale had copied into its snapshot. A sale an app priced itself (a till) is passed on the invoice or order as `given_promotions` (`{snapshot, source, counted, at, applied: [{promotion, line, amount, code}]}`, the lines already net of it). Each promotion must exist, be the company's (or every company's), have been in force at the sale's moment (dates, weekdays, hours, customer, channel, place, a good code; switching it off since does not void the sale), and no amount may exceed what the computation gives for that promotion on that line, over the lines as they were before it and with only the promotions given, plus one smallest currency unit for its rounding. What is given becomes the document's **Promotions Applied**, so the **Promotions Given** report counts it, a credit note gives back its share, and a usage limit counts it: once per submission by ERP's conditional update, or not at all when the app says `counted` (it counted already). A `source` (the app's id for the sale) is recorded on one submitted document only, however many are submitted at once (an advisory lock on the source, then a look at the submitted documents).
- **A numbering series chosen per document.** **Numbering Series** (Setup) defines, for a kind of document (sales and purchase orders, deliveries, receipts and invoices, stock and journal entries, payments), a template as usual (`TINV-{FY}-{seq:5}`), whether it is gapless, whether it is the default of its kind (per company). A document's **Numbering Series** field, set by a person, an app or a rule, names the one it takes when it is submitted; else the localization seam may answer a series by name (`Localization::number_series`); else the default of its kind; else the usual number, as before. A series of another kind, another company's or a switched-off one is refused at creation. A gapless series takes its counter inside the submission, so documents refused after taking a number leave no gap.
- **Carriers through connections.** Saving a **Carrier Connection** makes one platform connection for it (one more for each further address its calls go to), whose operations `rate`, `label`, `track` and `cancel` are its calls; ERP's own HTTP client is gone (the label's file, when the answer gives an address, is still fetched with the platform's vetted client). Descriptions written for 0.24 work as they were. The API Key, API Secret and Inbound Secret are moved into the connection when typed and cleared from the carrier; the upkeep puts each carrier made before on a connection once (turned on only if the carrier was). A label is bought once under a double press and under a rolled-back run (the connection's call key). Tracking calls go to the connection's inbound address; `auth: token` is checked by the platform; `hmac` (a body signed without a timestamp) is not a scheme it checks, so such a carrier is tracked by the upkeep (6 hours when it had none). The old address under `/api/site/{workspace}/inventory/carriers/` is gone: point carriers at `/api/connections/inbound/{id}`.
- **Stored value's proof as a secret parameter.** `prove` and `balance` take the card's code and PIN as `secret: true` parameters: the platform keeps them out of the audit trail, approval requests and error texts. Nothing of ERP's own masking duplicated that.
- **Approvals that ship.** Purchase orders (by **Purchase Approval Settings**' bands) and payments out (new **Payment Approval Settings**: a payment to a supplier or a refund to a customer) have default approval policies in their packages' `approvals:`, off until **Ask for Approval** is ticked. The person who made the document never approves it; stand-ins and escalation are the platform's. 0.23's `docs/approvals/purchase_order.json` is gone (a workspace that applied it keeps its own policy).

For data already there: nothing changes until an administrator updates the app and then makes a series, passes promotions, ticks Ask for Approval; carriers are moved by the upkeep on the first start. Screens: Carrier Connection's form shows **Connection**; Numbering Series, Payment Approval Settings and the new fields are generic forms. `ui/` is not rebuilt.

## ERP 0.24.1, Finance 0.6.1: two faults of workspaces not yet updated

Both were in code released in 0.23.0 and 0.24.0 and neither showed in a test, because every test started from a fresh install.

- **Carrier tracking logged a database error on every start, for every workspace.** The upkeep asked Postgres for `make_interval(hours => c.track_every_hours)`, and the column is a bigint where `make_interval` takes an integer. Shipments were never tracked by the upkeep. The hours are now cast. The same mistake was searched for in every crate (`make_interval`, interval arithmetic on bound values, dates against mismatched types); the other `make_interval` already cast.
- **Finance's backfill of the payment run lines' supplier email failed and was queued again, for ever.** It named the child entity `PaymentRunLine`, which has no table of its own, so the platform built SQL with an empty table name. It now names the lines' table, `e_payment_run__lines`. Workspaces with Finance 0.5 or older fill the email the next time backfills run, with or without the update applied (the schema is synced when the server starts; only seeds and versions wait for the administrator). No other backfill or upkeep of ERP or its add-ons assumes a table, column or seeded row the workspace may not have.
- **An upgrade test** (`addons/finance/tests/upgrade_it.rs`) installs ERP 0.22.0 and Finance 0.5.0 from their package files at commit `ebb1931`, makes documents, boots this build on the same database, runs every upkeep and backfill before and after the update, and asserts that nothing is logged at warning level, no job fails and the documents are intact. CI now fetches the whole history for it. The carrier test now runs the upkeep's tracking.

No administrator action; nothing in `ui/` changed.

## ERP 0.24.0, India 0.6.0, Stock Operations 0.2.0, Manufacturing Operations 0.2.0, Warehouse Management 0.3.0: carriers, labels and scanning, goods in transit, rejected goods, by-products, planning by period, India's TDS and GST returns as data

Operations rows OP-17, OP-20, OP-24, OP-28, OP-31, OP-39 and OP-42, and finance rows FN-28 and FN-38 in part.

- **Carriers behind one interface (OP-17).** A **Carrier Connection** (Inventory) describes four HTTP calls — rates, label, tracking, cancel — as templates over the shipment and JSON pointers into the answers (rates, the label file in base64 or at a URL, the tracking number and link, the cost, the error, which statuses mean later); its API Key, API Secret and Inbound Secret are secret fields; a Test Carrier answers from fixtures. Ship by Carrier on a delivery note or a purchase return makes a **Carrier Shipment** with its parcels (weight, dimensions): Get Rates, Choose Rate, Buy Label (the file attached, tracking number and link kept; the row is locked first and the same idempotency key goes with every attempt, so it is bought once), Track (asked, by the upkeep every *Track Every (Hours)*, or by the carrier's own call to `/api/site/{workspace}/inventory/carriers/{connection}`, signed by HMAC or a token, refusals counted), Cancel Label. *Label Cost*: Not Booked (the default), Absorbed (freight booked against Freight Owed, taken back on cancel), or Charged to Customer (also a line of the Freight Item on the invoice made from the delivery, once). No carrier is named in the code; `docs/carriers.md` has two worked examples.
- **Labels (OP-20).** Document templates `inventory.item_label` (a small page with a barcode), `inventory.item_label_printer` (label-printer text), `inventory.parcel_labels`, `buying.serial_labels`, `stock_ops.batch_label`, `wms.bin_label`, printed for many records at once by the platform's labels call.
- **Scanning (OP-31, the server's part).** The company's read-only capability `core.company.scan` says what a scanned text is: an item by barcode or code, a batch, a serial, a bin, a document by number or a shipment by tracking number, a GS1 element string's item (by its GTIN), batch, expiry, serial and quantity; with the unit, at most 20 matches, ambiguous when more than one answers.
- **Goods in transit (OP-28).** A Material Transfer may *Ship Now, Receive Later*: the goods go into a transit warehouse (the entry's, the company's new **Transit Warehouse**, else its first, made when it has none) at their value; **Receive** makes the receipt, in parts, with what is short or damaged written off (stock adjustment or an account given) or claimed (to an account) with a reason; the transfer's lock stops two receipts taking the same goods; cancelling gives them back. Warehouses have **Holds** (Stock, Transit, Rejected): only Stock is offered to orders, deliveries and promising. Report **Goods in Transit**; Stock Balance shows what each warehouse holds.
- **Rejected goods (OP-24).** A receipt's **Rejected Qty** goes into its line's or the company's new **Rejected Warehouse** (made when there is none) at no value, never billed, the order counting only what was accepted. **Return Rejected Goods** makes the return of what is left (never more than was rejected, the order untouched) or a debit note against the invoice that billed the receipt. A quality inspection may be Accepted with a **Rejected Qty**: that part moves to rejected when the receipt is submitted and the receipt is priced again.
- **By-products and co-products (OP-42).** A BOM's **By-products and Co-products**: by-products valued first at a value per unit (scrap with a recovery value) or a share of cost; co-products share the rest with the main item by quantity, a ratio or standard values (**Co-products Share Cost By**, **Main Item's Ratio or Standard Value**). Production and subcontracting receipts receive them; the values sum to the cent.
- **Planning by period (OP-39).** An MRP run may **Plan By** day, week or month over a **Horizon** and **Plan Across** several warehouses: demand (sales orders by delivery day, work orders' materials, planned parents), stock and orders already there by period; a warehouse short takes another's spare stock by a proposed transfer before anything is bought; new orders lot-sized by the item's **Planning by Warehouse** (safety stock, minimum, multiple, maximum, lead time); **Action Messages** on existing orders: bring forward, push out, cancel, increase, decrease. Create Orders also makes the transfer. Both planners now net and lot-size with the same code (`planning::net`, `planning::params`): the run without a period and the production plan's raw materials.
- **India's withholding and GST returns as data (FN-28, FN-38 in part).** India seeds TDS categories (194C, 194H, 194J(a), 194J(b), 194I(a), 194I(b), 194Q) with dated rates and thresholds, booked to each company's TDS Payable by its account number (a category's new **Account Number**, for companies without a row of their own), and GSTR-3B and GSTR-1 as tax return definitions with their exports `india.gstr3b_json` and `india.gstr1_summary_csv`. Boxes the engine cannot express are By Hand and listed in `docs/india-returns.md`. Nothing is filed.

For data already there: nothing changes until a connection, a transit transfer, a rejected quantity, a BOM's other outputs, a run by period or a planning row is made; seeded categories and returns arrive when an administrator updates India. Rejected quantities on receipts submitted from now are kept in stock.

## ERP 0.23.0, Finance 0.6.0: promotions on changed orders, stored value held for orders, erasure, dimensions everywhere, promising and holding stock, purchase approvals

Loose ends other apps reported against 0.19.0 to 0.22.0, and the first operations rows (OP-10, OP-11, OP-21).

- **Promotions when an order changes.** Update Items on a submitted order prices its promotions again: a code it already counted stays good though used up since, a promotion the change brings in is counted once, one it drops is given back. A credit note gives back each returned line's promotions (`applied_promotions`, negative), so the Promotions Given report nets returns; a line returned in parts takes its share in proportion and the part that returns the rest takes exactly what is left (`promotion_returned` on the line keeps what was given back), so the parts sum to the cent. A return counts no code.
- **Stored value before the invoice.** A kind taxed when redeemed is untaxed on orders and quotations as on invoices. **Holds**: `accounting.stored_value_kind.hold` (with a proof, `prove` takes `hold`) sets an amount of an account aside for a submitted sales order; the account shows it as `held`, no redemption or transfer may take it, `balance` answers `held` and `available`; it ends once: released (`release`, or the order cancelled), expired after the kind's new **Hours an Order Holds Value** (72), or redeemed as one payment from the account when an invoice of the order is submitted. Public `stored_value::hold` and `release`.
- **Instrument numbers.** A mode of payment's company row may carry a book of numbers (next, last, prefix, digits): a payment out by instrument without a number takes the next on submission (one locked update, never the same number twice; a used-up book is refused), and is dated its posting date when undated. Finance's payment run lines take a cheque number each.
- **Erasure reaches 0.19.0 to 0.22.0.** A supplier's IBAN and BIC (Finance) are erased with their email; payment run lines keep the supplier's email and lose name, IBAN and BIC with them (a backfill copies the email onto earlier lines). Retained, and named in the answer: payments, payment instruments (which now link their customer or supplier, backfilled), withholding certificates and bad-debt write-offs, as the books; the stored value account as before. The bank file a run kept stays with the run.
- **Dimensions everywhere.** The trial balance (movement per value), general ledger (lines by value, each subtotalled) and cash flow take `group_by` as profit and loss and the balance sheet do. The tax an early-payment discount takes back is kept on the payment (`discount_taxes`) and reaches the tax summary and tax returns on the payment's day, as less output or input tax.
- **What can be promised (OP-10).** A draft order's stock line shows what is available at its warehouse (`available_qty`) and gets a **Promised Date** when it has none: today when it is there, the day a purchase order or work order brings enough, else the item's lead time. The company's read-only capability `core.company.availability` answers the same per warehouse without saving.
- **Holding stock (OP-11).** Company settings **Stock Reservation** (Count Only, as before; or Hold), **Reserve When** (Submit or On Demand) and **Reservation Lasts (Days)**, and an item group's own **Stock Reservation**. Under Hold an order's line holds what is free when it is submitted (and changed, or when Reserve Stock is pressed), the rest back-ordered (`stock_reserved_qty`, `backorder_qty`, `reserved_until`); the stock balance is locked first, so of two orders racing for the last stock one holds it; no delivery, sale or stock entry may take what other orders hold, and the order's own delivery uses its reservation. Release Reservation, cancelling, closing and the time limit give it back.
- **Purchase approvals (OP-21).** **Purchase Approval Settings** keeps value bands; `docs/approvals/purchase_order.json` is the approval policy on submitting a purchase order that reads them, applied once as the README says (a package cannot ship one).

For data already there: nothing changes until a company chooses Hold, a mode gets a book of numbers, a kind's order is held, or the approval is applied. Promised dates fill on drafts saved from now.

## ERP 0.22.0, Finance 0.5.0, EU 0.3.0: dimensions, instruments, payment runs, write-offs, recurring journals and tax returns

- **Accounting dimensions** (`AccountingDimension`): a code, its values (a list, or the records of an entity), the accounts, account types or root types that need it, and defaults by company, cost centre, project, party and item (first matching row). Journal lines, payments and their deductions, sales and purchase invoices and their lines carry `dimensions` ({code: value}, a line's over its document's); every posting fills defaults, refuses an unknown value or a required one missing, and writes them to the ledger's `dims`, served by the partial GIN index `journal_line_dims`. Lines from before read as none; reversals mirror their originals. The trial balance, general ledger, profit and loss, balance sheet and cash flow take `dimension` and `dimension_value` (cost_center and project too); profit and loss and the balance sheet take `group_by` (a column per value, one for none, and their total). Finance's budgets may be against a dimension's value (what is booked; orders carry no dimensions).
- **Payment instruments**: a Mode of Payment may be paid by instrument, with its instruments received and issued accounts per company and a charge for a bounce. A payment by instrument records the number, the date written on it and its bank, books to the instruments account and makes a Payment Instrument; Deposit, Cleared (not before its date, into the bank), Bounced (reverses a clearing, takes the payment back so its invoices are owed again, charges the customer unless left off, raises `accounting.instrument_bounced`), Cancel Instrument and Replace. The upkeep sends `accounting.instrument_due` once when a received instrument's date comes.
- **Payment runs** (Finance, `PaymentRun`): propose bills due by a day and those whose early-payment discount is open on the pay date, leaving out bills on hold (Hold Payment / Release Payment on a bill), bills another run holds and suppliers under the least; adjust; submit (the workspace's approval policy on Payment Run, if it sets one); Make Payments: one payment per supplier as the person pressing it, each in a savepoint (refused ones Failed with why), remittance advice `finance.remittance_advice`, and the bank's file from the run's template (`finance.bank_transfer_pain001`, ISO 20022 pain.001.001.03, or `finance.bank_transfer_csv`; a bank's own is a template) kept on the run. Pressed again it pays nothing twice. Suppliers have an IBAN / account and a BIC / bank code.
- **Early-payment discounts**: a payment's allocation may take a discount to an account, the tax taken back in the invoice's proportion when it reduces the tax; payment terms say the accounts per company and the treatment, and Finance takes the discount by itself on a payment in time.
- **Bad-debt write-off** (`BadDebtWriteOff`, `WriteOffReason`): one action, to the reason's account, less the relief a country gives through `Localization::bad_debt_relief` (none by default); Record Recovery books what comes back, the relief's share owed again.
- **Recurring journals** (`JournalTemplate`): lines made into an entry every month, quarter, half-year or year until an end date or a count, submitted or as drafts, reversed the day after for accruals; once per period under a lock and a unique (template, period).
- **Tax returns** (`TaxReturnDefinition`, `TaxReturn`): boxes summed from the tax ledger by tax, rate, category, direction, place and document kind, formulas in exact decimals, boxes by hand; adjustments with reasons; filing keeps the values and closes the period to invoices; the report Tax Return Box drills to documents; `accounting.tax_return_csv` exports it. The EU add-on seeds Ireland's VAT3.

For data already there: nothing changes until someone defines a dimension, a mode of payment by instrument, a run, a reason, a template or a return definition.

## ERP 0.21.0, India 0.5.0, EU 0.2.0, UK 0.2.0, thirteen countries 0.2.0: promotions, and tax registrations through the seam

Promotions over a whole sale, for orders, invoices, the till and the web shop alike (POS PS-16, PS-40, PS-66, PS-69 to PS-71; Commerce CM-60 to CM-62; operations OP-7).

- **A promotion** (`Promotion`, Selling menu) says when it applies (dates, weekdays, hours in the company's new Time Zone, customers or customer groups, channels a document names, warehouses or places an app names, a code, a first order, a minimum spend or quantity over a set of items), what it gives (percent or amount off the document or the qualifying lines, buy some and get some free or at a percent or a price, cheapest or dearest first, a bundle price, free delivery, a free item added as a line) and how it combines (priority, alone or with others, also on lines with their own discount or not, a cap).
- **Pure and shared.** `ferrum-erp-promotions` computes it without a clock or a database (feature `wasm` for the browser, beside `ferrum-calc`), so a till prices offline exactly as the server. Item-level pricing rules come first; promotions then go by priority on what each line has left. A discount on several lines is spread by largest remainder; each line keeps its exact share (`promotion_percent`), so its taxes are on what is left and a return of part of it gives back the same share.
- **Kept on the document.** `applied_promotions` says what each promotion took off each line, with its code. Promotions run on a draft order or invoice of its own; an invoice made from an order, a delivery, a return or a debit note keeps the shares it copied.
- **Codes** (`PromotionCode`): one shared code or many unique ones, each with its own limit and the promotion's overall one; counted once when a document is submitted, given back when it is cancelled; of two documents taking the last use at once, one gets it. An unknown code and a used-up one get the same answer.
- **Delivery charges** are lines of an item marked Delivery Charge: only free delivery takes them off.
- **Report** Promotions Given: discount by promotion, month and channel, in company currency.
- **For other apps:** `promotion::price_lines` and the read-only contracted query `core.company.price_lines` (lines, customer, channel, place, moment, codes, currency, price list in; priced lines, promotions applied, codes rejected and totals out; nothing saved, no code counted); `promotion::candidates` gives a till the promotions to take offline; `promotion::count_uses` counts a document's codes.

A country's tax registrations, through the localization seam: `Localization::tax_ids` (a company's or a party's registrations, each with its label and value) and `Localization::registered` (a registered business or not), asked with `localization::tax_ids` and `localization::registered_business`; the core says nothing by itself. India answers with the GSTIN and its GST category, the EU with the VAT number, the UK with the VAT registration number and each of the thirteen countries with its registration number. A draft sales order or invoice keeps the seller's and buyer's in `tax_registrations`, which their prints read; documents priced before keep printing as they did.

## ERP 0.20.1: a card's code and PIN never come to rest

The platform writes an action's parameters to the audit log and a capability's result to its receipt, so 0.20.0 logged the code, PIN and other card's code given to stored value's issue, redeem, refund and transfer and an account's New Code PIN, and kept codes made for new cards in the receipts.

- **Prove, then act.** A code and PIN go only to the kind's new `prove` (`accounting.stored_value_kind.prove`, read only, never logged), which keeps their hashes and answers a proof for one operation on one kind, used once, gone after five minutes; a code it makes is answered there, once. `issue`, `redeem`, `refund` and `transfer` take the proof (`transfer` its other card's as `to_proof`) and refuse a code or PIN; their results no longer carry a code. Under the same effect key the same code gets the same proof, so retries still repeat. New Code takes a proof, or makes the code and, for a kind that needs one, a PIN, shown once. The public functions in `stored_value` keep their signatures and prove inside. **Callers of the capabilities change**: prove first, then pass the proof.
- **Cleared.** On install, the codes and PINs 0.20.0 wrote are blanked in those operations' own audit events (the redaction recorded, the chain unbroken) and the made codes taken out of their receipts; nothing else is touched.

## ERP 0.20.0: stored value

Gift cards, store credit and prepaid packages, built once beside the ledger so the till, the web shop and Bookings use the same thing (POS PS-34 to PS-37, Commerce CM-42, Bookings BK-27 and BK-29).

- **Kinds.** A Stored Value Kind holds money in the company's currency or a count of units (sessions, washes) that pay for the items it lists; is held by a bearer or by the customer who buys it; sits in a liability account; and says whether it can be topped up, transferred, cashed out or used in part, whether refunds go back onto it, whether it needs a PIN, who may issue it by hand, its least and most loads and balance, its expiry (none, or so many days from issue or from last use) with a warning period, what unused value becomes (stays owed, income at expiry, or income over time at a stated expected share), and whether tax is charged when it is sold or when it is redeemed. Nothing is seeded.
- **Accounts and their ledger.** A Stored Value Account keeps its balance and the value the books owe, each the sum of its own append-only ledger, every entry tied to its document and journal entry, never below nothing in the database; changes lock the account first, so of two tills taking from one card one waits and is then told what is left. Codes are kept as a salted hash and their last four characters; wrong PINs and unknown codes are limited. Block, unblock, a new code (shown once), adjust and cash out.
- **Selling.** An item names the kind it sells (and the units one loads); its invoice lines go to the liability, taxed as any line or not at all as the kind says, and open or top up an account on submit. Cancelling the sale takes the value back, refused once it has been used. Issue by hand against the kind's Adjustment Account.
- **Redeeming.** A payment entry naming an account or a code pays a customer's invoices from it, the liability in the bank account's place; units pay their items' lines at what they were bought for. Refund on a credit note goes back onto the card that paid, or onto new store credit for a return without its receipt.
- **Expiry** by ERP's upkeep, once per account, with the event `accounting.stored_value_expiring` raised once before it.
- **Reports**: Stored Value Outstanding (by kind and age), Stored Value Statement, Stored Value Issued and Used.
- **Capabilities** `accounting.stored_value_kind.balance`, `issue`, `redeem`, `refund`, `transfer` and `reverse`, once per effect key, each undone by `reverse`, and the same as public functions in `stored_value`.

## ERP 0.19.1, Warehouse 0.2.3, Shop Floor 0.2.3: the tuned design system

Rebuilt with Ferrum-Frontend 9e7190c, the design system as tuned after the landed build was reviewed. The left menu's icons are chosen so that none repeats on more than three rows and each fits its row; their drawings load beside the first page instead of inside it, so the page starts lighter; a row that scrolls sideways fades at the edge where there is more, in every browser and with reduced motion; a printed record leaves out empty fields and keeps its totals with the table; menus and popovers sit inside the page's landmarks for assistive technology; a selection bar folds what does not fit into More on a narrow screen. Nothing else changes.

## ERP 0.19.0, India 0.4.0, Canada 0.1.1: delivery region, tax summary and withholding

- **Where the goods go, without an address.** Sales orders, deliveries and invoices, and purchase
  orders, receipts and invoices, have a delivery country and region. Countries' rules read one
  thing, `localization::ship_to`: the ship-to address, else those two fields, else the party's
  address. A draft's delivery fields follow its ship-to address, and a typed country becomes its
  ISO code, on any document priced through `calculate`. Canada reads it; India's place of supply on
  a sale is the state the goods are delivered to when the document states a delivery, then the
  place typed on the invoice, then the customer's registration as before.
- **Tax summary.** A report for any period of the tax each submitted sales and purchase invoice
  stored in its tax breakdown, by tax account, category, rate and reverse charge, output and
  input: the taxable base and the tax in company currency, credit notes netting, cancelled
  invoices left out, each group opening on its invoices. In the Accounting menu.
- **Withholding by category.** Withholding categories (deducted on the bill, deducted on payment,
  or collected on a sale; on the net or the grand total; dated rates with per-document and yearly
  thresholds; the whole year's base or only the part above the threshold once it is crossed;
  rounding to whole units; an account per company) and withholding certificates (a lower rate or
  none, for a period, up to a limit). Suppliers, customers and items name a category and an
  invoice or payment can name its own. Bills deduct, payments deduct in proportion to what they
  settle and on what they advance (a later bill is withheld only on the rest), sales invoices
  collect; returns take back their share and cancellations reverse. A Withholding report lists
  every document's rows. No category is seeded: a country's are its add-on's to add.

## ERP 0.18.2, Finance 0.4.2, Stock Operations 0.1.2, Manufacturing Operations 0.1.2: item group accounts and batch expiry

- **Item groups' accounts are read.** A line that names no income or expense account takes the
  item's, then its item group's or the nearest parent group's, then the company default. Invoice
  and return lines, the posting of a line that still has none, Finance's purchase order budget
  dimensions and material request commitments, and the subcontracting receipt's service charge all
  pick it the same way. A stock item bought still waits on stock received but not billed.
- **Expired and disabled batches no longer leave for use.** A delivery, a sale that updates stock,
  a product bundle's delivery or a production consumption is refused a disabled batch or one past
  its expiry on the posting date, naming the batch and its expiry. Writing it off (a material
  issue), moving it to another warehouse, sending it back to the supplier, counting or revaluing it,
  cancelling an earlier posting and a customer's return still work.

## ERP 0.18.1, Warehouse 0.2.2, Shop Floor 0.2.2: the redesigned interface

The interface follows the upgraded design system, rebuilt with Ferrum-Frontend 76c4fad. Text uses the kit's type roles (nothing under 12px) and controls its height tokens; loading shows skeletons shaped like what is coming; empty, no matches, denied, offline and failed are told apart; status colours come from stored state ids. The interface check now runs the UI lint against an empty baseline. ERP's own pages are recomposed: the home strip is linked counts by urgency, Accounts today is a prioritised queue, and statements name their company, period and currency and mark groups and totals with weight and rules; a negative no longer flips its sign right to left. Warehouse and Shop Floor are rebuilt on the kit's frame, tabs, page heads and states (they had been built before the redesign); scan and confirm buttons are 44px on touch; a failed queue says so.

## ERP 0.18.0, Finance 0.4.1, Procurement 0.1.4: orders that change, and credit that holds

- **Update Items** on a submitted sales or purchase order (a person who may submit it): a line's
  quantity up or down, never below what was delivered, received or billed on it; a line added (an
  item, priced by the price list and pricing rules on a sale, or a description with its price); a
  line with nothing delivered, received or billed removed (quantity 0); the order's delivery or
  required-by date moved, with the lines that had it; and the price of what is not yet billed on a
  purchase order, or on a sales line without an item. Totals, taxes, status, percentages and
  reserved stock follow. Each change is one audit event (`update_items`) saying what changed from
  what to what. The changed order runs every app's checks as at submission (CRM's "an order keeps
  what was quoted", the countries', Finance's budget commitments, Procurement's requests and
  quotations).
- **Closing an order** keeps, on each line, what was still open (**Closed Short**) until it is
  re-opened; re-opening an order with nothing open is refused.
- **Allowances**: **Over-Delivery and Receipt Allowance (%)** and **Over-Billing Allowance (%)** on
  the item, else the company's. Within them a delivery, receipt or invoice goes through and the
  order line shows the excess; beyond them the refusal says what was ordered, what is allowed and
  what is asked. Returns give back what was actually delivered, excess included.
- **Credit control**: a customer's **Credit Limit** is checked on a sales order, a delivery note and
  an invoice, against open orders not yet billed, deliveries not yet billed and what is
  outstanding, each counted once (a delivery or invoice made from an order adds nothing). Over it,
  the document is refused, saying the limit, what is committed and what it adds; an Accounts
  Manager can fill in its **Credit Release Reason**, which is kept on it. **On Credit Hold**, with a
  reason, stops new orders, deliveries and orders growing; payments, credit notes and billing what
  was delivered go on.
- **Statement of Account** (report): a customer's or supplier's, in their currency, over a period:
  opening balance, each invoice, note, payment, refund, opening invoice and journal entry with a
  running balance, the closing balance and its ageing (current, 1-30, 31-60, 61-90, over 90); its
  company-currency closing agrees with the general ledger. Without a party, every customer with a
  balance. Price lists and item prices are in the Selling menu.

Refused, in words: a change to a closed, completed, cancelled or fully billed order; a quantity
below what was fulfilled or billed; removing a line with anything fulfilled or billed; a typed price
on a sales line with an item; a price change on a fully billed line; a change another app refuses.

Not done: a statement is not printed with the letterhead (the platform prints documents, not
reports); a change cannot be released over the credit limit; CRM counts what was ordered of a
quotation on submit and cancel only, so it does not follow a change until it implements
`after_save` (docs/contracts.md).

For data already there: nothing changes until someone sets an allowance, a credit limit or a hold.
The credit limit, checked on invoices before, now also counts open orders and unbilled deliveries,
and is checked on orders and deliveries. The new fields (`over_delivery_allowance`,
`over_billing_allowance` on items and companies; `credit_hold`, `credit_hold_reason` on customers;
`credit_release_reason` on orders, deliveries and invoices; `closed_qty` on order lines) reach a
workspace with its next schema update: no SQL migration. The interface is not rebuilt; its names in
Arabic and Hindi gain the new fields', translated by the model, to be reviewed by native speakers.

## ERP 0.17.0, India 0.3.1: documents that print like documents

- **A letterhead a company fills in once.** The company's form has three new sections:
  **Letterhead** (address lines, city, state or region, postal code, phone, e-mail, website and a
  **Logo**, an image uploaded to the company's files), **Bank Details on Documents** (account name,
  bank, account number or IBAN, and a branch, SWIFT, routing or IFSC code, as free text) and
  **Document Defaults** (default terms, for documents that carry none of their own, and a footer).
  Every layout below prints what is filled in and leaves out what is not: a company that has filled
  in nothing prints its name, as before. Where India's add-on holds the registered address
  (**Address** on the GST section), the layouts prefer the letterhead address and fall back to
  India's, so neither has to be typed twice.
- **Print layouts** for sales invoices (titled **Invoice**, **Credit Note** for a return and **Debit
  Note** for a supplementary invoice, each naming the invoice it is against, giving the reason of a
  note with no original, and marked **Price only** where no goods move), sales orders, delivery
  notes, purchase orders, purchase receipts, purchase invoices (the company's own record of the
  bill, a **Debit Note** when it is a return), payment entries (**Receipt**, **Payment Voucher**,
  **Refund** and **Transfer**, listing the invoices each settles, its deductions and what stays on
  account), journal entries (a voucher with debits and credits and their totals) and stock entries
  (titled by their purpose, with the warehouses that purpose has). The trade documents show the
  letterhead; the party with billing and shipping addresses and tax ID; number and dates; the
  customer's PO number or the supplier's invoice number; each line's name and description,
  quantity with unit, rate, discount where any and amount; every tax with its rate and amount (and
  the taxable amount per rate where the invoice has a breakdown), a note where prices include tax
  or a tax is reverse-charged; the totals before tax, discount, tax, rounding and the total, and on an invoice what was
  paid or credited and what is still due; the currency and, for a foreign one, the rate and the
  total in the company's currency; the party's payment terms; bank details on invoices and pro
  formas; terms; the footer; and a small **Draft** or **Cancelled** mark when the document is not
  submitted. A credit note, debit note or goods return prints the amounts credited or returned
  without minus signs. A line without an item prints its own description. They print on A4 or
  Letter with system fonts only, repeat a long invoice's table header on each page, never split a
  totals block, and read right to left where the text is Arabic.
- **Two ticks.** **Print as Pro Forma Invoice** on a sales order titles it Pro Forma Invoice, adds
  the bank details and says it is not a tax invoice. **Show Prices on the Print** on a delivery
  note prints rates, taxes and totals on it; without it a delivery note travels without prices.
- **India:** the GST tax invoice stays the invoice where India is installed and gains the
  letterhead's logo, contact line, bank details, default terms and footer; the letterhead's address
  is printed when filled in, the registered address when not.

What to fill in: the company's **Letterhead**, **Bank Details on Documents** and **Document
Defaults** (Company form). Not printed, because the platform's print templates cannot do it: the
amount in words, and the currency's symbol (the code is printed) and the precision of a company's
own currency on a stock entry (two decimals).

For data already there: nothing posted changes; documents print with the new layouts the next time
they are printed or saved as PDF, and look plainer where no letterhead is filled in. The new fields
reach an upgrading workspace with its next schema update: there is no SQL migration. They are named
`acc_address_line1`, `acc_city`, `acc_phone`, `acc_email`, `acc_logo`, `acc_bank_name`,
`acc_print_footer` and so on, on the company, for imports and the API. The interface is not rebuilt;
its names in Arabic and Hindi gain the new fields' (25 each), translated by the model, to be reviewed
by native speakers.

## ERP 0.16.0, Finance 0.4.0, India 0.3.0: no entry barrier for a company switching books

- **Lines without an item.** A sales or purchase invoice line, and a sales or purchase order's, may
  be a description, a quantity and a price booked straight to an account: rent, an electricity
  bill, a consultant's fee, a one-off charge. Leave **Item** empty: the line goes to the company's
  default income or expense account unless it names one, with its cost centre, and is taxed by the
  document's template (included in the price, compound, rounded per line, as any line). It takes no
  price list or pricing rule and moves no stock. Everything after treats it as a service item's
  line: totals and the ledger, part billing from an order, credit and debit notes against it
  (counted on its line, by its description when the note does not name it), credits of price
  alone, deferral over a service period, the sale mirrored in a group company's books. Registers,
  reports and e-invoices show its description. Deliveries and receipts keep items only: an order's
  lines without one are left off them, and an order of services alone is To Bill at once. India: a
  line without an item carries its own **HSN/SAC** code, needed on a GST-registered company's sales.
- **Opening invoices.** The invoices still open in the old books come in one record each (**Opening
  Invoice**: the party, the old invoice's number and date, its due date, the amount still open and
  its currency at the rate it is carried at; a negative amount for an open credit, an advance or an
  unused credit note), from a spreadsheet through the platform's import. **Post Opening Invoices** on
  the company posts every draft at once against its Opening Balance Account, all or none. Each is an
  open item under the number the party knows, aged from its own dates, that a payment settles as
  it settles an invoice made here: allocation, part payment, the exchange difference in another
  currency, the refund of an opening credit, Get Outstanding Invoices, and the Finance add-on's
  dunning.
- **A journal entry's party line** may give the number the party knows (**Invoice / Reference No**),
  its own **Due Date**, and the party's currency with its rate and the amount in it (the debit or
  credit is worked out), so opening balances entered the old way age by their real due dates and
  are settled in their own currency.
- **Transfers.** A payment entry of type **Internal Transfer** moves money between two of the
  company's bank and cash accounts, with no party, a date and a reference. Between two currencies,
  each side is in its account's currency; a rate not given is worked out from the two amounts, and
  given both, what the sides differ by is an exchange gain or loss as on any payment. It is cancelled
  like any payment; Finance reconciles it on both accounts' statements.

Refused, in words: a line without an item that does not say what it is, has no account to go to, or
is booked to a group, receivable, payable, bank, cash or stock account (naming the line);
an opening invoice of zero, in another currency without its rate, a number already carried in for
that party, dated after its opening date, or already in these books as a submitted invoice (a sale's
number, a supplier's invoice number); cancelling one while payments are allocated to it; another
currency on a journal entry line without a party or a rate; a transfer to the same account, to an
account that is not a bank or cash account of the company, or with allocations or deductions.

For data already there: nothing posted changes. Journal entries' party lines made before age on
their entry's day under its number, as before; payment entries made before, and those other apps
make with a type and a party, are Receive or Pay as before. Lines with an item are checked and
booked exactly as in 0.15.0, whatever account they name. On selling lines a price is typed on a line
without an item only: on a line with one it comes from the price list or a pricing rule, and a price
a person sends for a new item line, or for a line whose item changed, is not kept (the engine's own
documents, an order made from a quotation, keep theirs). India's
HSN/SAC on a sales invoice line is now copied from the item when the invoice is saved rather than
fetched, so an invoice keeps the code it was made with. The new fields and the Opening Invoice
entity reach an upgrading workspace with its next schema update: there is no SQL migration, and the
opening account is the company's Opening Balance Account, which the standard chart has (Create
Standard Chart of Accounts sets it on a company without one). Finance 0.4.0 needs ERP 0.16.0: its
reconciliation reads a transfer's receiving side, and its dunning lists opening invoices. The
interface is not rebuilt; its names in Arabic and Hindi gain the new fields' (640 each), translated
by the model, to be reviewed by native speakers.

## ERP 0.15.0: returns, credit and debit notes, and refunds

- **Create Return** on a submitted delivery note and purchase receipt, and **Create Debit Note** on
  a submitted purchase invoice (until now its debit note was a box to tick by hand), beside the
  sales invoice's **Create Credit Note**. Each makes a draft carrying the original's lines,
  prices, taxes, currency and rate, for what is still returnable; a returned delivery or receipt
  takes back what its order shows delivered or received.
- Each line of a return counts against the original's line it gives back, and the original shows
  per line what came back (**Returned Qty**) and, on invoices, what was given back before tax
  (**Credited**, **Debited**). A return beyond what is left is refused, naming the item and what is
  left; cancelling a return gives its quantity back. A return of a return, against a draft or a
  cancelled original, or (of a delivery or receipt) of an item the original did not move, is
  refused, and the original is not cancelled while returns stand against it. A note may still
  credit, against an invoice, an item billed on another (a subscription's seats billed on a
  supplementary invoice): that line counts against none of the invoice's.
- A credit of price alone: **Create Credit Note** (or **Create Debit Note**) with a share of the
  price makes a note that moves no goods, with its tax in proportion; what all the notes give back
  on a line never exceeds what was billed on it. A fixed charge (Actual) is given back in the share
  of the lines given back.
- A credit note, or a supplier's debit note, without its original invoice is accepted with a
  **Reason** (goodwill, a rebate, a correction from before these books): its taxes as entered, no
  quantities checked, and goods come back only with Update Stock, at the line's **Cost of Goods
  Returned** or their current valuation.
- Goods come back at the cost they left at: a credit note's on an invoice whose goods left on a
  delivery note at that delivery's cost (it took today's valuation), and a purchase return at the
  receipt's cost (FIFO items leave by their layers, as any issue does). Serial numbers and batches
  that come back must be ones the original moved.
- **Create Debit Note** on a sales invoice: an invoice charging more on it (a price increase,
  something charged short), linked to it, posted and counted against the credit limit as an
  invoice, and shown on the original (**Debit Notes**), which is not cancelled while it stands.
- Refunds: a payment entry with **Refund** ticked pays a customer, or receives from a supplier, and
  gives back their open credit (a credit note's balance, an
  overpayment, an advance), in part or in full, never more than is open and all of it allocated,
  in the credit's currency with the exchange difference booked as payments do; cancelling it
  restores the credit. **Refund** on a credit note or supplier's debit note with credit left makes
  that payment. A customer's refund debits the receivable and credits the bank.
- A full credit note mirrors its invoice to the cent (inclusive and compound taxes, a fixed charge,
  per-line and document rounding, cash rounding), in the invoice's currency at the invoice's rate:
  a return takes its original's currency and rate unless it names them, and one in another
  currency is refused.

For data already there: returns made before 0.15.0 are counted on their originals by the
migrations `selling/sql/001_returns.sql` and `buying/sql/001_returns.sql`, each old return line
tied to the first line of its original with its item. Payment entries made before, and those other apps
make, are unticked: a customer's receipt or a payment to a supplier, as before. A payment to a
customer without the tick is refused in words, never booked as a refund. Credit and debit notes have no menu entry of their
own: a menu lists entities and reports only, and the invoice lists filter on Is Return and Debit
Note. The interface is not rebuilt; its names in Arabic and Hindi gain the new fields' (594
each), translated by the model, to be reviewed by native speakers.

## 0.14.13

The reports it defines in code (their titles and parameters) have names in Arabic and Hindi too, with its models' and manifest's (558 each in ui/src/locales/names). Translated by the model, to be reviewed by native speakers.

## 0.14.12

Rebuilt with Ferrum-Frontend 43d7779: the names of its models, fields and manifest in Arabic and Hindi (551 each in ui/src/locales/names, which the platform serves to every page of the workspace, so a record's labels, the launcher and the bar read in the person's language), and the sentences its pages still showed in English (split around a link or a figure, built in code from a template or word by word) whole and translated (383 words each in ui/src/locales). Translated by the model, to be reviewed by native speakers.

## 0.14.11

Rebuilt with Ferrum-Frontend 389b2af: its own words carry built-in Arabic and Hindi (317 words each, ui/src/locales, translated by the model and to be reviewed by native speakers), fetched for the page's language only. The labels it keeps in objects, its dialogs, its page titles and the words it keeps in variables go through t() as well, and the names and sizes it shows as they are keep their order right to left. Its pages are drawn once their words are in, and its entry carries only the parts of the kit it uses.

## 0.14.10

Rebuilt with Ferrum-Frontend 1f5981d: an action's link, code or token shown once is kept in a dialog to copy, and on a page that reads right to left, English left untranslated keeps its own order. Its own words go through the kit's t() (289 places), so a workspace's own words for its language reach them, and Admin, Interface words lists them under it (dist/words.json).

## 0.14.9

Rebuilt with Ferrum-Frontend 8a1c2e7: a workspace's own words for its interface (Admin, Interface words) reach its pages as they load; an attachment field that holds a picture shows it; and a value another record already has is said so, where the form said the record had been changed by someone else. Its own screens' margins, paddings, borders, alignment and insets go by the line's start and end, so they mirror right to left as the kit's do; what it places by coordinates (boards, timelines, charts, handles) stays as it was.

## 0.14.8

Rebuilt with Ferrum-Frontend 9d80f4f: right to left, its pages mirror as they read (icons that point along the line, margins and alignment by the line's start and end, arrow keys along it), and the records pages' words are in Arabic and Hindi.

## 0.14.7

Rebuilt with Ferrum-Frontend 204b713: a new record's box whose default is 1 shows ticked, as it is saved.

## 0.14.6

Rebuilt with Ferrum-Frontend 6cfda39: an action's dialog says every refusal, the errors on what the action made (another record's rows) among them, and an action with parameters and a confirmation asks once.

## 0.14.5

Rebuilt with Ferrum-Frontend b39fffb: its pages show times on a person's own clock when they chose one on their Account page, while today and due dates stay on the workspace's day.

## 0.14.4

Rebuilt with Ferrum-Frontend d350579: its pages show times on the workspace's clock, naming the zone when it is not the browser's, a draft numbered on submit is headed as a draft, and a record of an app that is not installed says so.

## 0.14.3

Rebuilt with Ferrum-Frontend 20d08e5: a record page reads an empty number or check as the server does, so an action whose condition needs one shows, and a workspace's settings open as their one record.

## ERP 0.14.2, Procurement 0.1.3, Finance 0.3.2: record pages' actions ask for what they need

Found walking procure to pay in a browser: a material request's Create Purchase Order was refused
("no usable approved supplier for Coffee grinder: choose a supplier for them") with nowhere to choose
one. Seven actions read parameters their metadata did not declare, so a record page could never send
them; two of them could not work from a page at all.

- A request for quotation's Create Supplier Quotation asks which invited supplier quoted (required;
  it was refused every time from a page).
- A bank line's Create Payment Entry asks for the customer who paid, or the supplier who was paid
  (`customer` and `supplier`; `party` still works); it was refused every time from its record page.
  Create Journal Entry asks for the account and a remark.
- A material request's Create Purchase Order asks for a supplier for the lines whose item has none
  approved; Create Stock Entry for where the stock comes from; Create Work Orders for where the
  materials come from.
- Import Bank Statement (CSV) is no longer a button on the bank account's page, which could not send
  a statement: the Import screen does that.
- A purchase invoice made from an order or a receipt holds its draft's place with
  `PENDING-<number>` as the supplier's invoice number; submitting it with that is refused ("Enter
  the supplier's own invoice number"). In the walk a typed number was appended to it and the bill
  went in as `PENDING-PR-2026-00001GC-2026-501`.
- Also in this release: `docs/contracts.md` publishes what apps that post through the engine may rely on: the ledger's,
  open items', stock's, pricing's and the countries' operations, each in the caller's transaction,
  with what it refuses and whether calling it twice does it twice. `tests/contract_it.rs` holds
  each guarantee: a posting balances or writes nothing, a reversal reverses once, an invoice's item
  opens once and takes no more than it is owed, stock is not issued beyond what is there.

## ERP 0.14.1: rebuilt with Ferrum-Frontend ae13c69

- In a workflow state that names what may change, the other fields show read-only, and the fields
  the state needs show required.

## ERP 0.14.0: a subscription's revenue over the days it pays for, and MRR as plans stood

- A subscription invoice's lines carry the days they bill as their service period, so a plan whose
  item defers its revenue bills (it could not: a deferred line needs its period) and is earned day
  by day over the period. A cancellation or a smaller plan gives the unused days back on a credit
  note deferred over those same days, so what is earned is what was used, month by month, rather
  than all of the refund on its day.
- A credit note's deferred lines are recognised like their invoice's, negative, over the days they
  credit (ERP 0.9.0 refused them: a refund reversed income on its date while the invoice went on
  earning). The deferred revenue and expense report lists them too.
- A line is deferred like its item when it is added with the days its service covers; afterwards
  its own setting stands. Until now an item's deferral never reached a line, since an unset
  checkbox already reads as unchecked when prices are worked out.
- Subscription metrics read each subscription's MRR as its plans stood on the day: changes of
  plans are recorded from the day they take effect (a change dated before a later one replaces
  it). The report adds expansion and contraction, so start, new, expansion, contraction and churn
  take the start to the end, and net revenue retention.

## ERP 0.13.0: a sale within the group, in the buyer's books too

- A sales invoice to a customer that represents one of the group's companies says so (**Group
  Company**), and **Create Purchase Invoice in the Group Company** makes that company's purchase
  invoice from it: from the supplier that represents the seller, with the sale's number and day as
  the supplier's invoice number and date, at the sale's net prices; the buying company's own taxes
  and accounts apply. It is made once, and the sale is not cancelled while the purchase invoice
  stands (FERRUM-ERP-005).

## ERP 0.12.0: non-controlling interests and a group's cash flow

- A company can say how much of it its parent holds (**Held by the Parent (%)**, 100 unless set).
  The group's owners hold a company through the chain above it, and the rest is
  **non-controlling interests** (IFRS 10): the consolidated balance sheet splits its equity into what
  is attributable to the owners of the parent and the non-controlling interests, and the
  consolidated profit and loss its profit the same way. Each company's share held outside the group
  is taken of its own net assets at the closing rate and of its own profit at the rates of its days;
  a company's investments in the group's companies are left out of its net assets, so that a chain
  is not counted twice. `meta.non_controlling_interests` shows how each company's part is made up.
  The group's totals are unchanged (FERRUM-ERP-005).
- The **cash flow** of a group (`consolidated`): every flow translated at the rate of its day,
  business within the group left out, each company's own bank and cash accounts as its cash, at the
  rates of either end, and what that leaves the effect of exchange rates on cash (IAS 7). Business
  eliminated only in part shows as a line of its own, so the statement ends where the group's cash
  does.

## ERP 0.11.0: a group's books translated as IAS 21 says

- A group's consolidated trial balance, profit and loss and balance sheet translate a company in
  another currency as IAS 21 does (FERRUM-ERP-005): its assets and liabilities at the closing rate,
  its income, expenses and equity at the rate of their own day where the books have one (the latest
  on or before it, as a document takes its rate), else at the closing rate. A group that keeps only
  closing rates sees the same figures as before.
- What translating at different rates leaves is the **Foreign currency translation reserve**, an
  equity line of its own on the consolidated trial balance and balance sheet (credit when the
  closing rate made the company's net assets worth more than the rates its income and equity were
  taken at). It is not profit: the consolidated profit and loss leaves it out. The intercompany
  difference is again only what was eliminated in part.

## ERP 0.10.2 and Finance 0.3.1: a reversal day worked out when it is submitted

- A journal entry that reverses itself, and an exchange revaluation, take "the day after" as their
  reversal day when they are submitted, from their day then. It was worked out while the document
  was a draft, so the form's preview filled it from the first date given and kept it when the date
  changed: an accrual drafted on 5 November and moved to 31 October would have reversed on
  6 November. Found walking an accrual in a browser. A reversal day someone chooses is kept as before.
- Interface rebuilt with Ferrum-Frontend f62c200: an action says what it did ("1 deferred line
  recognised through 2026-10-31") rather than "done".

## ERP 0.10.1: the standard chart reaches companies made before it grew

- **Create Standard Chart of Accounts** on a company that already has accounts now adds the
  standard accounts it lacks, under their standard parents where the company has them (without
  the standard number when another account holds it), and sets the default links still empty.
  Nothing the company has is changed. A company made before 0.9.0 had no Deferred Revenue or
  Prepaid Expenses, so a deferred line was refused; walking deferred revenue in a browser found
  it, and the refusal points at this action.

## ERP 0.10.0: accruals that reverse themselves, and what remains deferred

- A journal entry may reverse itself, as an accrual or a prepayment does (FERRUM-ERP-006): marked
  **Reverse It**, it is taken out again on its reversal day, the day after unless another is
  chosen, when the invoice or payment it stood in for is booked. The daily upkeep reverses it on
  that day, once (locked, so two replicas at once reverse it once), and one whose day's period is
  closed waits for the next round; one whose day has already come is reversed as it is
  submitted. Cancelled after its reversal, nothing more moves. Such an entry books to accounts only: what a
  customer or supplier owes comes with their invoices. The design is the exchange revaluation's,
  which already reversed itself the day after.
- **Deferred Revenue and Expense**, a report of every deferred line of a company's submitted
  invoices (sales or purchase): its service period, its amount, what was recognised and through
  when, what still waits on its deferred account (which is what the account holds once
  recognition has run), and what recognising through a day would move.
- The standard chart has Accrued Income (1180) and Accrued Expenses (2160).

## ERP 0.9.0: revenue and expense over a service period

- Deferred revenue and expense (FERRUM-ERP-006), as ERPNext defers them: an invoice line marked
  deferred, with the days its service starts and ends, books to a deferred revenue account (a
  liability) or a deferred expense account (an asset) instead of its income or expense account.
  Recognition moves what each day of the period earned or used to the line's own account, under
  the invoice, so cancelling the invoice reverses what was recognised with the rest; the last day
  takes what rounding left. It runs for every company through the end of last month, and the
  company's **Recognise Deferred Revenue and Expense** recognises through a day an accountant
  chooses (not one still to come). Each line shows what was recognised and through when. Two
  runs at once (on two replicas, or an accountant's and the monthly one) recognise each day once:
  each invoice is locked while its lines are recognised.
- An item may be deferred by default (Deferred Revenue, Deferred Expense); a line is deferred like
  its item unless it says otherwise. A deferred line needs its service period; a return and a
  stock item are not deferred.
- The standard chart has Deferred Revenue (2150) and Prepaid Expenses (1170), the company's
  default deferred accounts.
- Your orders says "Billed, to deliver" of an order billed in full before it was received (it read
  "To deliver"), found walking the supplier portal.

## ERP 0.8.0, Procurement 0.1.2, Warehouse 0.2.1 and Shop Floor 0.2.1: a supplier's orders on the portal

- **Your orders**, a page of the workspace's portal for suppliers (FERRUM-ERP-011): someone whose
  address is a supplier's, or one of its contacts', sees the purchase orders sent to that supplier
  (their dates, when they are required, how much was received and billed, and the order as the
  workspace prints it, in PDF too) and the bills ERP holds from them with what is still owed and
  when it is due. Drafts and cancelled orders are not theirs to see; another supplier's are not
  found. It is the buying package's site, `/api/app/buying/portal/orders` and `…/bills`, beside
  the selling package's "Your invoices", in the same interface release.
- With Procurement, the page also lists the requests for quotation waiting for the supplier's
  answer before their deadline, each with the link the supplier was e-mailed (signed alike, so
  the same page); answered, a request leaves the list (`/api/app/procurement/portal/rfqs`).
- ERP's interface and the Warehouse and Shop Floor interfaces are rebuilt with Ferrum-Frontend
  2e0e132: a field's label names its control for assistive technology, and a record whose title
  is a link shows that record's title, not its id.

## India 0.2.2: e-invoices checked against the IRP's own rules

- The e-invoice tests apply the IRP's published value checks (its developer portal's Generate IRN
  validations, read on 5 November 2026: item and invoice sums, CGST and SGST within the state,
  IGST otherwise, cess, the round-off's range and the ±₹1 tolerance with the portal's three
  examples) to every kind of e-invoice ERP builds: within the state, to another state, under
  reverse charge, to an SEZ unit, exports with and without IGST, a credit note, and lines in
  paise with a rounded total (FERRUM-VERIFY-002).
- What they found: an invoice to another state or an SEZ unit carrying CGST and SGST was sent as
  it was, and the IRP refuses it; it is now refused here, naming the IGST template. IGST charged
  within the state is marked `IgstOnIntra`, as the IRP asks.

## ERP 0.7.1: what the assistant knows in ERP's pages

- A `shell.assistant` contribution (FERRUM-AI-006): asked from one of ERP's pages, the assistant
  knows what a submitted, draft or cancelled document means, where what customers and suppliers owe
  comes from, that the reports hold the books' figures (and which), and what finance books and
  groups are; it suggests five questions to start with. Needs a Ferrum that knows the point (#49).

## ERP 0.7.0: a group's books

A company can have a parent; a parent and every company under it are a group, and its books add up
(FERRUM-ERP-005).

- A Consolidated Trial Balance, and a Consolidated choice on the profit and loss and the balance
  sheet: the group's companies in the parent's currency, each at its latest exchange rate on or
  before the end date, on the parent's chart (an account by its number, else its name; in the
  statements an account the parent lacks shows on the nearest one above it that it has).
- The group's business with itself is taken out: what a customer or supplier that represents one of
  its companies owes or is owed, and lines on accounts marked Eliminate in Consolidation (intercompany
  sales and costs, investments in a subsidiary and its capital) unless their entry is with someone
  outside the group. A parent's own equity stays.
- What does not cancel shows: an entry taken out only in part leaves an intercompany difference, and
  what two companies say they owe each other is set side by side, with how far they disagree.
- Adding up a group takes being allowed to see each of its companies.

Not yet: income and expense at each day's rate with a translation reserve (IAS 21: everything is at
the closing rate, as ERPNext does), ownership percentages and minority interest, consolidating the
cash flow, and an intercompany invoice mirrored into the other company.

## ERP 0.6.0 and Finance 0.3.0: finance books

Books kept side by side, as ERPNext's finance books keep them: IFRS beside local rules, a tax book
beside both.

- A journal entry with no finance book is in every book; one with a book adjusts that book alone. A
  book is the common ledger and its own entries, and balances: the database checks that all of an
  entry's lines are in its book.
- A book's entries adjust its valuations. They may not touch receivables or payables: what customers
  and suppliers owe is the same in every book.
- Trial balance, general ledger, profit and loss, balance sheet and cash flow take a Finance Book and
  say which they show. With none they show the common books, as before: nothing changes for a
  company without books.
- Cancelling a book's entry reverses it in that book. The year-end closing closes every book, each
  into an entry of its own, so each book's retained earnings carry its own result.
- Budgets, exchange revaluation and the finance overview read the common books.

Not yet: assets depreciating differently per book (Assets), and consolidation across companies.

## Warehouse 0.2.0 and Shop Floor 0.2.0: what holds when things repeat, arrive late or go wrong

From a review of the connected system, against a release, of what happens under retries, crashes and
physical exceptions. **Nothing has touched physical equipment, and none of this is a safety claim.**

Warehouse:

- Releasing a task twice is one mission. A lost answer gets the first mission back, two requests at
  once write one, and the ledger's own index refuses a second live command for a task. A new attempt
  comes only from a mission that never started. Handing a task on its way to someone else is refused.
- A move proves what moved. Confirming takes a scan of the load as well as the place: a handling unit's
  label, or the item with its lot and serial. **Anything confirming a task now has to send these**
  (`unit_scan`, or `item_scan`, `lot_scan`, `serial_scan`). A manager can finish one that cannot be
  scanned, with a reason; it stays on record as `Manual`, and every task says what established it.
- A refused scan stays on record. The audit was being written in the transaction that was then rolled
  back, here and at packing.
- A scan used once cannot finish another task, where it used to mark it done with nothing moved.
- What a lost mission was bringing is still owed. Found on the way, a pick or a line's supply goes on
  from there as a new task, and found where it was going it has arrived. A pick ended with a wave
  saying Picked and nothing to do, and a run's material found at the line was not counted. What
  nobody found, or a person gave up on, is written on the wave's shortfall. A shipment nothing reached
  closes.
- Documents can be taken back in a managed warehouse. Cancelling a receipt looked for its stock at the
  line and could not succeed, and neither could cancelling an issue. A receipt now goes back out by the
  inbound bin, if it is still there, and an issue comes back in by it.
- A robot's short load is not a short pick: what did not arrive stays out of reach until someone finds
  it. A mission turned down after it was taken ends in someone looking, not on its way for ever. A
  report a task cannot take no longer retries for ever. A task at a site's station is finished there.
- Held stock cannot reach the line, and a task or run that finishes by recovery or cancellation now
  moves its wave and its run on.

Shop Floor:

- A machine starts only once its material is at the station. Releasing a run sets its material aside,
  so a second run cannot be released on the same stock, and the warehouse's progress moves the run from
  Waiting through Reserved to At Station. With no warehouse, a supervisor says so, on the record.
- Every prerequisite is asked again at that moment. A hold stops a start that has not reached the
  machine, and one that has is asked to stop.
- A machine already loaded says so on the run (`material_source: Preloaded`), and whoever releases it
  answers for that.
- Material said to have gone in can be taken back. A wrong lot stopped every report after it, with no
  way out. What has been posted stays posted, and both events stay on the run.
- **`machine.start_job` must be marked as kept to its app on the device**, or a run on it is refused:
  a start that can be asked for around these gates is not behind them.

## Warehouse 0.1.0, Shop Floor 0.1.0 and Quality 0.1.0: from the dock to the machine

Three add-ons that run on ERP's stock and work orders, and on Operations from the platform. They have
been run end to end on a real server with a simulated fleet and a simulated press. **Nothing has
touched physical equipment, and none of this is a safety claim.**

- **Warehouse** runs a warehouse down to the bin. Positions are a subledger of ERP's stock, never a
  second balance: the database refuses any commit where the two differ. Receiving by scan, putaway,
  wave picking, packing, partial shipments by the parcel, counts with a second counter, returns,
  holds, and storage billing for customers' stock. A robot's arrival moves nothing: stock moves on a
  scan at the destination, and when nobody can say where it is, the task says so until someone finds it.
- **Shop Floor** runs work orders on the floor. A run is released only with an approved revision, a
  qualified operator, equipment that can run and material there, and releasing it brings that material
  to the line. Events are idempotent, so a shaky terminal counts once. Lots trace forward and back,
  and OEE follows a written definition that says when a figure is unknown rather than zero. It sends
  machines an approved job number, never a program.
- **Quality** puts holds that stop shipping and consuming held stock, in ERP, the warehouse and on the
  floor, with nonconformances and corrective action. Whoever placed a hold does not release it.

## ERP 0.5.0 and Finance 0.2.0: the accountant's screens

ERP's own interface now has hand-made screens for the accountant's work, each with its rules in the
server and its figures worked out by hand in the tests.

- **Bank reconciliation** (Finance, in the sidebar): a bank account's statement lines beside what
  the books have for the selected one, with the bank's balance after each line. The statement's
  balance, the books' and the difference are always in view, with what makes the difference up.
  Exact matches are paired so that no payment and no line is used twice; `j` and `k` walk the
  lines, `Enter` accepts the match, `Shift+A` settles every exact match after showing them, and a
  line can be matched with several entries (with amounts you edit), turned into a payment or
  journal entry, or undone. A statement file is checked before it is imported: its columns are
  guessed, and the server's own trial run counts the new lines and the ones the account already has.
  New in the server: the account's `workbench` and `accept_matches` actions, and a `dry_run` for
  the statement import.
- **Payment allocation** (Finance, New Payment Allocation): a customer's or supplier's payments,
  credit notes and journal credits applied to their open invoices in one document, oldest invoices
  first with one button, with what is left over on both sides always shown. Each pairing's
  exchange gain or loss is worked out by the server before anything is posted. The document
  applies every pairing or none, and cancelling it opens them again; the payments, invoices and
  journals it applied cannot be cancelled before it.
- **Financial statements**: the profit and loss and the balance sheet can be set beside up to three
  earlier periods (the period before, or the same one a year back), each row with how much it moved
  and by what share; the profit and loss can be narrowed to a cost centre (with the ones below it)
  or a project. The new cash flow statement (indirect method) sorts what moved in the other
  accounts into operating, investing and financing by the account's type or by a new Cash Flow
  Section on the account (the standard chart marks its loans as financing), and must end where the
  bank and cash accounts did. The general ledger opens a group account as every account below it
  and can leave out the year-end closing, so any figure opens the entries behind it.
- **Exchange revaluation** (Finance, New Exchange Revaluation): at a period's end, each foreign
  currency balance (bank and cash accounts, each customer's receivable and supplier's payable,
  accounts kept in another currency) is carried at the day's rate and the difference goes to the
  exchange gain/loss account in one entry. As the gain is not realised, it is reversed the day after
  (or a day chosen; the daily upkeep posts a reversal whose day has not come), and cancelling takes
  it out at once. A day with no exchange rate is refused with the reason.
- **Accounts today** (Finance Overview, and a line on ERP's home for those who keep the books):
  overdue and soon-due receivables and payables, bank lines to reconcile, drafts waiting, months
  and years that have ended and are not closed (an Accounts Manager closes a month from there),
  and the cash there is.
- Not in this version: deferred revenue and expense (the invoice lines would have to post to a
  deferred account and a schedule recognise it), and dimensions beyond cost centre and project.

## ERP 0.4.1: tax rates as data

- Tax Rate (Accounting): a country's rate for a tax category from a day (and, optionally, to a
  day, for a state or province), kept as a record. Localizations prefer it to their built-in
  rates (`localization::rates`), so a new rate needs no release: the thirteen countries of
  `ferrum-countries` read it now. Codes are checked (ISO 3166-1 capitals), rates are at most 100%
  and cannot end before they start.

## Portugal 0.1.0

- Portugal (`ferrum-eu-members`, `pt`), on the European Union's add-on: invoices from certified
  software. Each invoice takes the next number of a series communicated to the AT (PT Series:
  FT, FS, FR, NC, ND, with the AT's validation code) and its ATCUD; it is signed (RSA, SHA-1,
  Despacho n.º 8632/2014) over date, system entry (Lisbon time), number, gross total and the
  series' previous signature, so the series forms a hash chain; it carries the four hash
  characters with the certificate's mention and the QR code's message (Portaria 195/2020: A to S,
  VAT by band, consumer NIF 999999990); cancelling marks it A. NIFs are checked; the small
  business exemption (article 53) and the construction reverse charge carry their legal texts.
  The producer's key and certificate number come from `FERRUM_PT_SIGNING_KEY` (PEM),
  `FERRUM_PT_CERTIFICATE` and `FERRUM_PT_KEY_VERSION`; without them submitting refuses.

## Romania 0.1.1

- Romania's connection to ANAF's e-Factura (`ferrum-eu-members`, `anaf`): Connect to ANAF starts
  ANAF's OAuth sign-in with the company's qualified certificate (`logincert.anaf.ro`); ANAF returns
  the user to `/api/app/ro/anaf/callback`, which checks the state it issued and takes the tokens
  (sealed, refreshed when they lapse). Queued CIUS-RO invoices are uploaded to e-Factura (test or
  production, `upload?standard=UBL&cif=`), ANAF's upload index recorded, and ANAF asked after them
  (`stareMesaj`) until it says ok (with the download ID of the signed invoice) or nok (with its
  errors). With the connection Off, invoices wait for their answer to be recorded by hand.

## Malaysia 0.1.1, with fixes to the United States and the United Kingdom

- Malaysia's e-invoices through LHDN's MyInvois (`ferrum-countries`, `myinvois`): a submitted
  invoice or credit note of a company that uses MyInvois (Sandbox or Production) is written as a
  UBL 2.1 JSON document of version 1.0 with the supplier's TIN, BRN, SST number and MSIC code,
  both parties' addresses with their state codes, each line's classification (022 by default) and
  tax type (01 sales tax, 02 service tax, 06 not applicable, E exempt), and a credit note's
  reference to the invoice's UUID; the connector takes a token (client credentials), submits it
  (base64 and its SHA-256), asks after it until LHDN validates it, and records its UUID, long ID
  and validation link (the QR code's), or LHDN's errors; cancelling within the 72 hours after
  validation cancels it at LHDN, later a credit note corrects it; consumers buy under the general
  public's TIN (EI00000000010), buyers abroad under EI00000000020; what the company still needs to
  set is said before submitting.
- The United States and the United Kingdom: a company whose AvaTax or HMRC mode is Off never
  reaches the service, even when the test address override is set.

## Singapore, Australia, New Zealand, Japan and the UAE 0.1.1, and the European Union 0.1.6

- Peppol PINT e-invoices (`ferrum-countries`, `pint`): Singapore (PINT SG for InvoiceNow,
  `urn:peppol:pint:billing-1@sg-1`), Australia and New Zealand (PINT A-NZ, `@aunz-1`), Japan
  (JP PINT, `@jp-1`) and the UAE (PINT AE, `@ae-1`, transaction type 00000000), on the business
  process `urn:peppol:bis:billing`, with each country's tax scheme (GST; VAT in Japan and the UAE),
  its tax category codes (Singapore's SR, ZR, ESN33, OS; Japan's AA for the reduced rate; the
  UAE's Z for exports) and its participants' electronic addresses (UEN 0195, ABN 0151, NZBN 0088,
  the T-number 0221, the TIN 0235 from the TRN's first ten digits), checked against PINT's rules
  and sent through the company's Peppol access point on submit (to customers on Peppol) or by
  action; the access point's answer recorded; the companies' addresses and Peppol IDs.
- The EU's UBL writer takes a profile's business process, transaction type and tax scheme.

## France 0.1.0, and the European Union 0.1.5

- France (`fr`, in `ferrum-eu-members`): the e-invoicing reform (receiving for all and issuing
  for large and mid-sized businesses since 1 September 2026, the rest from 1 September 2027):
  invoices to French businesses queued on submit for the company's plateforme agréée as EN 16931
  UBL with both parties' SIREN (BT-30, BT-47, scheme 0002), the PA's lifecycle statuses recorded,
  an e-invoice corrected by an avoir rather than cancelled; the e-reporting report of the other
  sales (consumers, abroad) by day and rate; the invoice's mentions (the category of the
  operation, the option for VAT on debits, and between businesses the late-payment penalties and
  the €40 recovery indemnity); SIREN and SIRET checked (Luhn; La Poste's by its digits' sum), a
  French VAT number's key checked against its SIREN and the SIREN taken from it; the franchise en
  base (article 293 B) and the reverse charge on subcontracting in construction (283-2 nonies).
- The EU's UBL writes the parties' legal registration identifier (BT-30, BT-47) with its scheme.

## Spain 0.1.0

- Spain (`es`, in `ferrum-eu-members`): VERI*FACTU invoicing records (RD 1007/2023; systems
  adapted before 1 January 2027 for companies, 1 July 2027 for others, RDL 15/2025). Each
  submitted invoice gets its record (F1, F2 without the customer's NIF, R1 and R5 corrections),
  its SHA-256 fingerprint chained to the company's previous record exactly as AEAT's
  specification computes it (its three test vectors pass), and the QR code's address for AEAT's
  verification service (test or production, parameters URL-encoded) with "VERI*FACTU" below it;
  cancelling adds a cancellation record to the chain; with VERI*FACTU on, records (breakdown by
  S1, S2, N2, E1–E6) go to the company's AEAT connection through the outbox and AEAT's answer is
  recorded. NIFs checked (DNI, NIE, entities). The recargo de equivalencia (5.2%, 1.4%, 0.5%) on
  sales to retailers under it; the Canary Islands, Ceuta and Melilla outside the VAT area (goods
  exported, services to businesses there not subject).

## Romania 0.1.0, and the European Union 0.1.4

- Romania (`ro`, in `ferrum-eu-members`): every invoice to ANAF's e-Factura as CIUS-RO
  (`urn:efactura.mfinante.ro:CIUS-RO:1.0.1`): counties coded ISO 3166-2:RO (RO-CJ; RO-B for
  Bucharest, whose town is its sector, SECTOR1 to SECTOR6), checked against CIUS-RO's rules,
  queued for the company's ANAF connection on submit; ANAF's upload index, verdict and download
  ID recorded; a validated invoice is corrected by a storno, not cancelled; CIFs checked (key
  753217532); the small business exemption (article 310) and the domestic reverse charge
  (article 331).
- The EU's UBL writes the parties' country subdivision (BT-39, BT-54) from their addresses' state.

## Belgium, Italy and Poland 0.1.0, and the European Union 0.1.3

- `ferrum-eu-members` (`addons/eu-members`, Ferrum localization.md L2): member states on the EU's
  add-on, each its own app, with what they add to the EU's VAT at home (small businesses'
  exemptions and the domestic reverse charge, each with its note on the invoice):
  - Belgium (`be`): invoices to Belgian VAT-registered businesses go through Peppol on submit
    (mandatory since 1 January 2026; one without both parties' Peppol IDs is refused); enterprise
    numbers (KBO/BCE) checked (modulo 97) and turned into 0208 Peppol IDs; the small business
    franchise (article 56bis) and the contractors' reverse charge, in French and Dutch.
  - Italy (`it`): FatturaPA (FPR12, schema 1.2.3) from the EN 16931 model with the Italian data
    (codice fiscale, regime fiscale, REA, codice destinatario or PEC; XXXXXXX and CAP 00000
    abroad), the Natura of lines without VAT (exports N3.1, intra-Community N3.2, services abroad
    N2.1, exempt N4, the reverse charge N6.x), the €2 virtual stamp duty over €77.47 not subject to
    VAT, checked against SDI's rules and queued for the company's SDI channel with the next
    progressive; SDI's receipts recorded; a delivered invoice is corrected by a credit note, not
    cancelled; partite IVA checked; the regime forfettario (RF19, N2.2).
  - Poland (`pl`): FA(3) structured invoices for KSeF (namespace of 25 June 2025, variant 3) with
    the rate codes (23, 8, 5, 0 KR, 0 WDT, 0 EX, zw, np I, np II, oo) and amounts by rate, the
    annotations, payment by transfer; corrections (KOR) cite the corrected invoice's KSeF number;
    queued for the company's KSeF channel; KSeF numbers recorded after their CRC-8 check; NIPs
    checked; the small business exemption (article 113).
- The EU's Peppol hand-over is a function (`ubl::send_peppol`) that member states call on submit.

## South East Asia, the Gulf, Australia, New Zealand, Japan, Mexico and China 0.1.0

- `ferrum-countries` (`addons/countries`, Ferrum localization.md L6 and L7): thirteen apps, one per
  country, on one engine for VAT and GST that work the common way (each item's category takes its
  dated rate on one of the country's tax rows; exports zero-rated; purchases at home recover the
  tax where it is recoverable; imported goods carry none; services from abroad reverse-charged
  where the country says, for all its companies or those whose setting says so; an item's own tax
  rate wins; a sales invoice that charges the tax needs the company's registration number; the
  country's accounts on a new company), each with its registration number's check and its return:
  - Singapore (`sg`): GST 9% (8% in 2023, 7% before), RC Businesses' reverse charge, the GST F5.
  - Malaysia (`my`): sales tax 10% and 5%, service tax 8% (6% before March 2024) and 6%, each on
    its own row and not recovered, service tax on imported taxable services, the SST-02 figures.
  - Indonesia (`id`): PPN 12% on 11/12 of the price (11% in effect), luxury goods at 12%, the
    16-digit NPWP, SPT Masa PPN's figures.
  - Thailand (`th`): VAT 7% to 30 September 2027 (the Code's 10% after, unless extended), the
    13-digit tax ID's check digit, PP.30.
  - The Philippines (`ph`): VAT 12%, the 2550Q figures.
  - Vietnam (`vn`): VAT 10%, 5% and the temporary 8% (to 31 December 2026), declaration 01/GTGT.
  - Saudi Arabia (`sa`): VAT 15% (5% before July 2020), ZATCA's VAT return boxes.
  - The United Arab Emirates (`ae`): VAT 5%, the VAT 201 by the company's emirate.
  - Australia (`au`): GST 10%, GST-free and input-taxed supplies, the ABN's check, the BAS's GST
    labels.
  - New Zealand (`nz`): GST 15%, the IRD number's check, the GST101A on the 3/23 fraction.
  - Japan (`jp`): consumption tax 10% and the reduced 8% on rows of their own (worked out once per
    rate per invoice, as qualified invoices need), the T-number, the return's national and local
    parts.
  - Mexico (`mx`): IVA 16%, the border regions' 8%, 0% and exempt acts, the RFC, the IVA return on
    a cash basis from payments.
  - China (`cn`): VAT 13%, 9% and 6%, small-scale taxpayers' 1% (3% from 2028) without input
    credit, the unified social credit code's check character.

## The United States 0.1.0

- The United States' add-on, `ferrum-us` (`addons/us`, Ferrum localization.md L4), for a company in
  the United States:
  - Sales tax where the goods go (the ship-to, else the billing address; over the counter, the
    company's location), and within an origin-based state (Arizona, Illinois, Mississippi,
    Missouri, Ohio, Pennsylvania, Tennessee, Texas, Utah, Virginia) where they ship from.
  - The ZIP code's combined rate (state, county, city, special districts) from the states' rate
    tables: a US Rate Table takes a state's table as published (Avalara's free tables' columns,
    rates as fractions or percentages, every line checked) and writes its ZIP codes' rates (US
    Sales Tax Rate) from its date; cancelling it takes them back. Without a ZIP code's rate, the
    state's own (the Tax Foundation's, 1 July 2026), and where local taxes apply submitting
    refuses until the rate is there.
  - Only in the states where the company is registered to collect; none on sales through a
    marketplace facilitator; customers' exemption certificates (resale, government, charities...)
    by state and date; products' taxability by state (US Product Taxability: exempt or a reduced
    rate) and not-taxable tax codes (NT); exports.
  - Use tax on purchases the supplier did not tax, at the company's location's rate, accrued as a
    reverse charge (Use Tax Expense to Use Tax Payable).
  - Sales reported to Avalara AvaTax through the outbox: each submitted invoice recorded
    (`createoradjust`, committed) with the tax it charged as a tax-amount override, with its
    exemption certificate and entity use code; AvaTax's own figure comes back, and an invoice
    whose tax differs is marked for review; cancelling voids it there (`DocVoided`).
  - Reports: sales tax by state and jurisdiction; economic nexus (each state's threshold, from the
    Sales Tax Institute's chart of 1 August 2026, measured as the state does, against gross,
    retail or taxable sales and transactions); Forms 1099 (payments to suppliers in a calendar
    year, by bank rather than card, against $600 to 2025 and $2,000 from 2026; TINs sealed and
    shown by their last four digits).

## Canada 0.1.0

- Canada's add-on, `ferrum-ca` (`addons/ca`, Ferrum localization.md L5), for a company in Canada,
  with the CRA's rates as dated data: GST 5%; HST 13% (Ontario), 15% (New Brunswick,
  Newfoundland and Labrador, Prince Edward Island), 14% in Nova Scotia from 1 April 2025 (15%
  before); PST 7% (British Columbia), RST 7% (Manitoba), PST 6% (Saskatchewan); QST 9.975%.
  - Each line is taxed in its province of supply: goods where delivered (the ship-to), services by
    the customer's address; outside Canada, a zero-rated export.
  - PST or RST where the company collects it (its registrations), unless the item is not subject
    to it or the customer buys for resale; QST in Quebec when the company is registered.
  - Zero-rated and exempt items carry no GST/HST.
  - Purchases: the GST/HST (and QST in Quebec) the company recovers.
  - The GST/HST return (GST34 lines 101, 103, 106, 109) and the QST return, from the books.

## The United Kingdom 0.1.0

- The UK's add-on, `ferrum-gb` (`addons/gb`, Ferrum localization.md L3), for a company in the UK:
  - VAT at the item's rate (standard 20%, reduced 5%, zero-rated, exempt); construction services
    to a VAT-registered customer who is not the end user reverse-charged (section 55A, the CIS
    reverse charge) with the invoice's mention; exported goods zero-rated; services to
    businesses abroad and digital services to consumers abroad outside the scope of UK VAT.
  - Purchases: services from abroad and CIS services reverse-charged by the company itself
    (input and owed VAT alike); imported goods carry no VAT on the supplier's invoice.
  - VAT registration numbers checked by HMRC's check digits.
  - VAT returns (UK VAT Return): the nine boxes worked out from the period's submitted invoices
    (boxes 6 and 7 in whole pounds, box 5 never negative), filed through HMRC's Making Tax
    Digital API (hmrc/vat-api's VAT (MTD) 1.0) once HMRC's declaration is made: Connect to HMRC
    signs in with OAuth (the callback at `/api/app/gb/hmrc/callback`), tokens are refreshed when
    they lapse, the fraud prevention headers (WEB_APP_VIA_SERVER) carry the filing browser's
    details when filed through `/api/app/gb/returns/{id}/file`, and HMRC's receipt or refusal is
    recorded on the return. A filed return cannot be cancelled.
- The European Union 0.1.2: TEDB's answers are read with quick-xml 0.42 (0.37 has two advisories,
  RUSTSEC-2026-0194 and RUSTSEC-2026-0195).

## Germany 0.1.0, and the European Union 0.1.1

- Germany's add-on, `ferrum-de` (`addons/de`, Ferrum localization.md L2), on the EU's:
  - XRechnung 3.0 (Download XRechnung): the EN 16931 invoice with Germany's CIUS, checked against
    KoSIT's rules (BR-DE-*, from its schematron) before it is written: payment instructions, the
    seller's contact, both parties' city and post code, a buyer reference (a public buyer's
    Leitweg-ID), a valid IBAN, and both electronic addresses (Peppol IDs, else the Leitweg-ID
    under scheme 0204 or an email under EM).
  - Small businesses (§ 19 UStG): no VAT on what they sell at home, with the invoice's mention;
    they invoice with their tax number.
  - The domestic reverse charge (§ 13b UStG): items marked so, sold to a business in Germany,
    carry no VAT and the mention that the customer owes it.
- The EU 0.1.1: a company's invoice address, contact and IBAN (checked by its check digits) go on
  its e-invoices (payment by SEPA credit transfer), and its tax number where it has no VAT number
  (EN 16931 BT-32), which also lets it invoice.

## 0.4.0, and the European Union 0.1.0

- The European Union's add-on, `ferrum-eu` (`addons/eu`, Ferrum localization.md L1). For a company
  in a member state it decides each sale's and purchase's VAT:
  - at home, the home country's rates;
  - goods to businesses elsewhere in the EU as intra-Community supplies (Article 138), services
    as reverse-charged (Article 196);
  - goods and digital services to consumers elsewhere in the EU at the destination's rates
    through the One-Stop Shop, when the company says so (above €10,000 a year);
  - exports exempt (Article 146), services to businesses outside the EU out of scope;
  - acquisitions from the EU and services from abroad reverse-charged by the company itself.

  Invoices carry the legal mentions, the customer's VAT number and VIES's consultation number. A
  supply without VAT to a business waits for the customer's VAT number to be confirmed in VIES,
  asked through the outbox whenever the number changes.
- Rates are data: the member states' standard rates come with the package (from the
  Commission's TEDB, each from the day it took effect), and Update EU VAT Rates fetches every
  rate from TEDB with the goods each reduced rate is for. A reduced-rate item carries its rate in
  each country, which Suggest EU Rates fills from its CN code; a rate is never guessed.
- EN 16931 e-invoices: Download e-Invoice (UBL) writes Peppol BIS Billing 3.0 (or plain EN 16931
  without Peppol IDs), checked against the standard's business rules first. Send via Peppol hands
  it to the company's access point connector through the outbox, which records delivery or
  failure. An invoice sent through Peppol is credited, not cancelled.
- Reports: the EC sales list, and the OSS return in euro.
- The localization seam gains `line_rates`: each line's own rates per tax account, set by a
  country after its item's (the EU's destination rates). Lines keep each tax account's category
  and exemption reason (`tax_categories`), which e-invoices read.

## India 0.2.1

- e-Invoices under reverse charge follow NIC's rules: an item's total leaves out the tax the buyer
  pays, as the invoice's total does (the IRP takes either, but the invoice's total must be its
  items'), and reverse charge is refused on exports (NIC allows it on B2B and SEZ invoices only).

## 0.3.0

What every country's rules build on (Ferrum docs/plan/localization.md, L0); needs Ferrum 4226865
or later.

- Tax categories and exemption reasons: tax rows and items' tax rates carry a category (Standard,
  Reduced, Zero Rated, Exempt, Reverse Charge, Intra-Community, Export, Out of Scope) and an
  exemption reason (a VATEX code or the law's words). Sales and purchase invoices keep their tax
  breakdown per tax, category and rate (EN 16931's BG-23): what is taxed and the tax, in the
  invoice's and the company's currency.
- Taxes per unit: the charge type On Item Quantity takes its rate as an amount per stock unit
  (excise, eco and packaging fees), and an item's tax rate can set its own amount.
- Reverse charge on a tax row: worked out and shown, never charged to the party. A purchase posts
  it to the row's account and to its reverse-charge account, so the supplier is owed the net; a
  sale posts nothing, and the portal shows it as the customer's to account for.
- Tax rounding per document (as before) or line by line, the company's choice.
- Orders, deliveries and invoices name the party's address and a ship-to (Address records, the
  party's primary ones unless chosen; one of another party gives way when the party changes).
  Countries' rules read where the goods go with `localization::ship_to`.
- India 0.2.0: a company's ISO country code decides whether India's rules apply (its name when it
  has no code). Purchases under reverse charge: a supplier or an invoice marked so takes the
  company's RCM templates, which new companies get with CGST, SGST and IGST RCM Payable accounts
  (a company set up before makes its own); services from abroad under reverse charge take IGST.
  e-Invoices mark reverse-charge sales (RegRev Y, the total without that tax) and report a cess
  per unit as non-ad-valorem cess, as e-way bills do.

Existing workspaces get the new fields and nothing else changes: documents keep their taxes and
totals until they are edited.

## 0.2.0

- Its packages and engine are this repository's (Ferrum docs/plan/erp-repo.md, stage 3): the
  packages accounting, inventory, buying, selling and manufacturing (`packages/`, byte for byte as
  workspaces have them, so nothing changes in a workspace and the version stays) and the engine on
  them (`src/`: ledger, open items, stock valuation, selling and buying, manufacturing and MRP,
  company set-up, the books' reports), which Point of Sale, Commerce, Assets, Field Service, HR
  and CRM build on. ferrum-domain keeps what every app shares.
- Countries plug in through `localization`: their rules for taxes (inside `pricing::calculate`, so
  ERP's documents and other apps' priced ones get them alike), checks before submitting and a new
  company's set-up. India is the first, now the add-on `ferrum-india` (`addons/india`) with GST,
  e-invoices and e-way bills. Its rules act only for companies in India (or naming no country): a
  company elsewhere in the same workspace gets no GST accounts, templates or checks. Every priced
  document gets the GST template for its place of supply, as invoices do: Commerce's carts and
  prices for a signed-in customer and Procurement's supplier quotations now too.

- ERP has a repository of its own (Ferrum docs/plan/erp-repo.md, stages 1 and 2): its manifest
  and India's, its interface (`ui/`, at `/erp/` and on the workspace's portal; built and committed
  in `ui/dist` and compiled into this crate), and its add-ons Finance, Procurement, Stock
  Operations and Manufacturing Operations (`addons/`, with their tests). The interface now draws
  the records frame from Ferrum-Frontend's packages (`@ferrum/records/frame`), as other apps'
  interfaces do. Its packages and their logic are still the platform's (stage 3). Earlier history
  is in the Ferrum and Ferrum-Frontend repositories.
