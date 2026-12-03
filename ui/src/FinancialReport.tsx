// A financial report layout while it is designed (S8-E2): the layout's own form on the left and, beside it, a preview that
// runs it for a company and a period before anyone relies on it. The figures are the server's (the layout's `run` action,
// read only, with the person's own rights); the preview shows its rows, and the accounts no row takes as a warning.

import { useQuery } from "@tanstack/react-query";
import { Route, Routes, useParams, useSearchParams } from "react-router";
import { ApiError, api, docPath, errorMessage, isolate, t, todayIso } from "@ferrum/client";
import { Alert, Button, StatePanel } from "@ferrum/kit";
import { FormView, LinkInput, useMe } from "@ferrum/records";
import { Ctl } from "./chrome";
import { Gate } from "./desk";
import { show } from "./money";
import { Loading, LoadFailed } from "./states";
import { type Column, fiscalYearStart, type Row } from "./statements";

export interface Run {
  columns: Column[];
  rows: Row[];
  meta?: { unplaced?: { account: string; root_type?: string }[]; unplaced_count?: number };
}

/** What the preview asked for, as the page's address holds it (so a reload or a link shows the same preview). */
export interface Asked {
  company: string | null;
  from: string;
  to: string;
  previewing: boolean;
}

export function FinancialReportDesk() {
  return (
    <Gate entity="FinancialReport">
      <Both />
    </Gate>
  );
}

function Both() {
  const { id = "" } = useParams();
  return (
    <div className="erp-two">
      <section aria-label={t("Layout")}>
        {/* The generic form reads its record from the address, as at /f/<entity>/<id>. */}
        <Routes location={{ pathname: `/f/FinancialReport/${id}` }}>
          <Route path="/f/:entity/:id" element={<FormView />} />
        </Routes>
      </section>
      <Preview id={id} />
    </div>
  );
}

/** The refusals worth the server's own words: it refused the layout or the period, which is not a failure of the page. */
const refused = (e: unknown) => e instanceof ApiError && [400, 403, 404, 409, 422].includes(e.status);

export function Preview({ id }: { id: string }) {
  const me = useMe().data;
  const [sp, setSp] = useSearchParams();
  const today = todayIso();
  const company = sp.get("company") ?? me?.default_company ?? null;
  const from = sp.get("from") ?? fiscalYearStart(today, me?.fiscal_year_start_month ?? 4);
  const to = sp.get("to") ?? today;
  const previewing = sp.get("preview") === "1";
  const put = (changes: Record<string, string | null>) =>
    setSp(
      (prev) => {
        const next = new URLSearchParams(prev);
        for (const [k, v] of Object.entries(changes)) v ? next.set(k, v) : next.delete(k);
        return next;
      },
      { replace: true },
    );
  const q = useQuery({
    queryKey: ["erp", "finreport-preview", id, company, from, to],
    enabled: previewing && !!company && id !== "new",
    retry: false,
    queryFn: ({ signal }) => api.post<Run>(docPath("FinancialReport", id, "actions", "run"), { company, from_date: from, to_date: to }, { signal }),
  });
  const d = q.data;
  const unplaced = d?.meta?.unplaced ?? [];

  let body;
  if (!previewing) body = <StatePanel kind="empty" title={t("Preview")}>{t("Choose a company and a period, then press Preview to run this layout.")}</StatePanel>;
  else if (q.error) {
    body = refused(q.error) ? <Alert tone="error">{isolate(errorMessage(q.error))}</Alert> : <LoadFailed error={q.error} onRetry={() => void q.refetch()} title={t("Could not run the layout")} />;
  } else if (!d) body = <Loading label={t("Running the layout")} />;
  else if (d.rows.length === 0) body = <StatePanel kind="empty" title={t("This layout has no rows yet")}>{t("Add rows to the layout, save it and preview it again.")}</StatePanel>;
  else {
    const amounts = d.columns.filter((c) => c.name !== "account");
    body = (
      <>
        {unplaced.length > 0 && (
          <Alert tone="warning">
            <strong>{t("Accounts in no row")}</strong>
            <ul>
              {unplaced.map((a, i) => (
                <li key={i}>{isolate(a.root_type ? `${a.account} (${a.root_type})` : a.account)}</li>
              ))}
            </ul>
          </Alert>
        )}
        <div className="table-wrap erp-statement">
          <table className="table">
            <thead>
              <tr>
                <th scope="col">{t("Row")}</th>
                {amounts.map((c) => (
                  <th scope="col" className="num" key={c.name}>
                    {isolate(c.label)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {d.rows.map((r, i) => (
                <tr key={i} className={r._bold ? "erp-total" : undefined}>
                  <td style={{ paddingInlineStart: `${(r._indent ?? 0) * 1.25}rem` }}>{r._bold ? <strong>{isolate(r.account)}</strong> : isolate(r.account)}</td>
                  {amounts.map((c) => (
                    <td className="num" key={c.name}>
                      {r._bold ? <strong>{isolate(show(r[c.name]))}</strong> : isolate(show(r[c.name]))}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </>
    );
  }
  return (
    <section aria-label={t("Preview")}>
      <h2 className="section-title">{t("Preview")}</h2>
      <div className="erp-bar">
        <Ctl label={t("Company")} htmlFor="fr-company">
          <LinkInput to="Company" id="fr-company" value={company} onChange={(v) => put({ company: v, preview: null })} />
        </Ctl>
        <Ctl label={t("From")} htmlFor="fr-from">
          <input id="fr-from" className="input" type="date" value={from} onChange={(e) => put({ from: e.target.value, preview: null })} />
        </Ctl>
        <Ctl label={t("To")} htmlFor="fr-to">
          <input id="fr-to" className="input" type="date" value={to} onChange={(e) => put({ to: e.target.value, preview: null })} />
        </Ctl>
        <Button onClick={() => put({ preview: "1" })} disabled={!company || id === "new"}>
          {t("Preview")}
        </Button>
      </div>
      {body}
    </section>
  );
}
