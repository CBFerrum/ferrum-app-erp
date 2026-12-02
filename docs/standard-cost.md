# Standard cost

An item whose *Valuation Method* is **Standard Cost** is valued, in each company, at that company's standard for it
(`standard_cost`, written only by a submitted **Standard Cost Update**).

**The invariant.** After every posting, a standard-cost item's balance in a warehouse is worth
`round(quantity × standard, the company currency's precision)`. A move is posted at the value its document offers (so
every document's own entry balances as before); then a move of value alone (`StockValueAdjustment`) tops the balance up
or down to the standard and books the difference to the variance account the document names:
purchase receipts, bills with stock, subcontracting receipts and landed costs to the company's *Purchase Price Variance
Account*; manufactured output to its *Production Variance Account*; anything else, and either of those when empty, to
the *Stock Adjustment Account*. A cancel posts the reversing move, whose top-up takes the difference back to the
account it was booked to (`stock_move.variance_account`).

**Worked numbers.** Standard 10. A purchase receipt of 10 at 12: stock 120 debit, received-not-billed 120 credit; then
stock 20 credit, purchase price variance 20 debit: stock holds 100. The bill at 12.50 clears 120 of
received-not-billed and books 5 more to the variance. Issues leave at 10 each; the last leaves none behind.
A Standard Cost Update to 11 with 10 in Stores and 5 in Finished Goods: stock 15 debit, *Standard Cost Revaluation
Account* (empty: stock adjustment) 15 credit, one entry of the update; the lines show the previous standard, what was on
hand and the change. An update is never cancelled: set the earlier standard with a new one.

**Locks.** Every posting takes the items' `standard_cost` rows `FOR SHARE` (by item id) before any balance
(`lock_balances`); an update takes them `FOR UPDATE` first, then the balances. So a posting in flight finishes before a
change of standard and a later one reads the new standard; both take the two kinds of lock in one order.

**Rules.** An item without a standard for the company cannot be received or issued. An item's method changes only when
no warehouse holds a quantity or a value of it. Accounts 5140 to 5160 are in the standard chart; a chart template need
not carry them.

**Not covered.** A standard per warehouse, cost roll-up from a bill of materials, variance reports, standard labour and
overhead rates.
