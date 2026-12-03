// The preview beside a financial report layout (S8-E2), rendered to HTML: it runs the layout for a company and a period, shows
// its rows and the accounts no row takes, and says plainly when there are no rows, when the server refused, and while it waits.

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { renderToString } from "react-dom/server";
import { MemoryRouter, Route, Routes } from "react-router";
import { ApiError } from "@ferrum/client";
import { describe, expect, it } from "vitest";
import { FinancialReportDesk, type Run } from "./FinancialReport";

const perms = { read: "all", write: "all", create: "all", delete: "none", submit: "none", cancel: "none", export: "all", import: "none" };
const asked = "?company=co&from=2026-01-01&to=2026-03-31&preview=1";
const key = ["erp", "finreport-preview", "fr1", "co", "2026-01-01", "2026-03-31"];
const run = (over: Partial<Run> = {}): Run => ({
  columns: [{ name: "account", label: "Account" }, { name: "amount", label: "Amount", type: "currency" }],
  rows: [
    { account: "Revenue", amount: "1500.5", _indent: 0 },
    { account: "Net profit", amount: "400", _bold: true },
  ],
  meta: { unplaced: [], unplaced_count: 0 },
  ...over,
});

function screen(search: string, seed: (qc: QueryClient) => void) {
  const qc = new QueryClient({ defaultOptions: { queries: { retryOnMount: false } } });
  qc.setQueryData(["me"], { default_company: "co", fiscal_year_start_month: 1, user: { id: "u", email: "a@b.test", full_name: "A B", is_admin: false, roles: [] } });
  qc.setQueryData(["meta"], { entities: [{ name: "FinancialReport", label: "Financial Report", label_plural: "Financial Reports", kind: "master", submittable: false, permissions: perms }], modules: [], packages: [] });
  seed(qc);
  return renderToString(
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={[`/e/FinancialReport/fr1${search}`]}>
        <Routes>
          <Route path="/e/FinancialReport/:id" element={<FinancialReportDesk />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}
const text = (html: string) => html.replace(/<[^>]+>/g, " ").replace(/&amp;/g, "&").replace(/\s+/g, " ");
const failed = (qc: QueryClient, error: Error) => qc.getQueryCache().build(qc, { queryKey: key }).setState({ status: "error", error, fetchStatus: "idle" });

describe("the financial report designer", () => {
  it("renders_the_preview_under_the_designer_route", () => {
    const t = text(screen(asked, (qc) => qc.setQueryData(key, run())));
    expect(t).toContain("Preview");
    expect(t).toContain("Revenue 1,500.50");
    expect(t).toContain("Net profit 400.00");
    expect(screen(asked, (qc) => qc.setQueryData(key, run()))).toContain("<strong>Net profit</strong>");
    // Before anything is asked, it says what to do and runs nothing.
    expect(text(screen("", () => undefined))).toContain("press Preview to run this layout");
  });

  it("shows_unplaced_accounts_as_a_warning", () => {
    const t = text(screen(asked, (qc) => qc.setQueryData(key, run({ meta: { unplaced: [{ account: "5100 - Rent", root_type: "Expense" }], unplaced_count: 1 } }))));
    expect(t).toContain("Accounts in no row");
    expect(t).toContain("5100 - Rent (Expense)");
    expect(text(screen(asked, (qc) => qc.setQueryData(key, run())))).not.toContain("Accounts in no row");
  });

  it("shows_empty_error_and_refused", () => {
    expect(text(screen(asked, (qc) => qc.setQueryData(key, run({ rows: [] }))))).toContain("This layout has no rows yet");
    expect(text(screen(asked, (qc) => failed(qc, new ApiError(422, "invalid", "the layout has a row that refers to itself"))))).toContain("the layout has a row that refers to itself");
    expect(text(screen(asked, (qc) => failed(qc, new Error("the server went away"))))).toContain("the server went away");
    expect(text(screen(asked, () => undefined))).toContain("Running the layout");
  });
});
