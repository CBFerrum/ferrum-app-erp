# Revenue contracts (Finance)

A **Revenue Contract** with a customer has a transaction price (net of tax, in the company's currency) and its
performance obligations, each with a standalone selling price and how it is satisfied: **Over Time** (by the day from
its start to its end), **Point in Time** (all of it when *Mark Obligation Satisfied* gives the day) or **By Progress**
(*Report Progress*: the percent complete as of a day). The price is allocated in proportion to the standalone prices; the
last obligation takes the rounding.

**Billing is not revenue.** An invoice line that names the contract books to the contract's liability account (the
company's deferred revenue account unless another is set); its own income account is kept and given back if the line
is taken off. Such a line is never also deferred. Billed is counted from the submitted invoices under the contract's
row lock; an invoice that would bill past the price is refused.

**Recognition** posts, per obligation, what it has earned through the day less what it has recognised, under the
contract's row lock: liability debit, income credit. What is earned beyond billing is moved to the contract asset
account (asset debit, liability credit) and back as invoices follow. So at every commit: the liability holds billed −
recognised + asset, the asset account max(recognised − billed, 0).

Worked numbers: price 1,200 for a licence (standalone 1,000) and a year of support (500): allocated 800 and 400. An
invoice of 1,200 credits the liability 1,200. The licence delivered: 800 to income. After a quarter of the support,
about 99 more.

**Changes** (*Change the Contract*): a new price, changed, added or removed obligations (only ones with nothing
recognised), with a reason. **Prospective**: what was earned before the day is recognised first and stays; the rest of
the price is spread by each obligation's unsatisfied share of its standalone price; an over-time obligation then earns
only the rest from the day. **Catch-up**: the whole price is allocated again and the next recognition (on the day)
posts the difference, either way. A re-estimated price is a catch-up of the price alone. Refused below what is billed
or recognised. Each change is kept in the contract's Changes.

The company's *Recognise Contract Revenue* runs every active contract through a day, each on its own; the upkeep does
it once a day through the end of last month. Cancelling a contract reverses what it posted; it is refused while
invoices bill it.

**Not covered.** Costs to obtain or fulfil a contract, financing components, disclosure reports, contracts in another
currency, progress taken automatically from projects.
