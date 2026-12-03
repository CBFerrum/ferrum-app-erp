# Finance

The accountant's work beyond posting, on ERP's ledger.

- **Bank accounts** tied to their ledger accounts, statements imported from CAMT.053, CAMT.052, MT940,
  OFX and QFX files or a CSV, each read by a statement format that is a record (a bank's own CSV is
  described once; importing a file again skips what is already there, by the bank's own reference where
  the file gives one), and a reconciliation workbench; bank rules book a line no entry explains (by its
  text, a pattern, direction and amount) as a journal or a payment, by hand, in bulk or as lines are imported;
  a bank feed described as a connection brings transactions without a file (no bank is built in), that pairs exact matches so none is
  used twice; a transfer between two of the company's accounts is cleared on each one's statement.
- **Payment allocation**: a customer's or supplier's payments, credit notes and journal credits
  applied to their open invoices in one document, with the exchange gain or loss of each pairing.
  Advances settle an invoice oldest first.
- **Payment terms** that split an invoice or order into installments with their due dates and early
  payment discounts, and **dunning** that reminds a customer of overdue installments level by level,
  with fees and interest, the invoices carried in from the books before among them.
- **Budgets** per account for a cost centre or project, phased by month and checked against what the
  books hold and, when the budget asks, what open orders and requests have committed.
- **Exchange revaluation** of foreign currency balances at a period's end, reversed the day after,
  and **period closing**, which moves the year's income and expenses to the closing account and locks
  the year so nothing more posts into it.
- **Subscriptions** billed once per period, prorated where a plan prorates.
- **Reports**: budget variance, the bank reconciliation statement, a cash flow forecast, receivables
  by installment, dunning and subscription figures, and an overview of what needs attention today.

## Automatic Payments (the connector with Payments)

Where Finance and Payments are both installed, the connector app Automatic Payments (`finance-payments`, package
`finance_payments`) takes subscription renewals and invoice installments from the customer's default saved payment
method on their due dates, retries a refusal on the company's days (Payment Retries, "3 5 7" by default), and gives
up cleanly: the subscription is cancelled with that day as its last, and the customer is told at each step. A
company may tell customers a number of days before each charge (Notice Before a Charge).

An administrator grants Finance (`app: finance`) "Charge Saved Methods" on each payment account, with `up_to` and
`per_day`, at a screen in Payments; without it every try fails with Payments' words. A Collection holds no personal
field: a customer link, amounts, and the reasons Payments gives.

## Subscriptions in 0.15.0

Plans may give a trial, a set-up fee, a most quantity, and what holding them gives (Subscription Access, which other
apps ask about with `finance.subscription_access.holds`). A subscription may be paid until a day elsewhere, carry
agreed prices, change plans now or from the next period, pause and resume, and keep a cancellation at the period end.
Customers see and change their own on the portal ("Your subscriptions"), within the plans offered to them.
