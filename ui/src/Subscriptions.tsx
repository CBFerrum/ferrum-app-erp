// A subscription's page (Finance, addons/finance/src/subscription.rs): its record, and a plan picker that changes
// its plans now or from the next period. The picker offers only plans billed on the subscription's interval and in
// its currency (one interval and currency is the server's rule too); the server's words are shown when it refuses.

import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { useParams } from "react-router";
import { api, ApiError, docPath, errorMessage, formatDate, isolate, newKey, t } from "@ferrum/client";
import { Alert, Badge, Button, confirmDialog, Field, StatePanel, toast, useShellTitle, type Tone } from "@ferrum/kit";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@ferrum/kit/primitives";
import { LinkInput } from "@ferrum/records";
import { act, amountInput, blank, RecordForm } from "./desk";
import { Loading, LoadFailed } from "./states";

export interface PlanRow {
  plan: string | null;
  qty: string;
  price?: string | null;
}

export interface Subscription {
  id: string;
  number?: string;
  status?: string;
  currency?: string | null;
  plans?: { plan: string; qty: string | number; price?: string | number | null }[];
}

interface Plan {
  id: string;
  billing_interval?: string;
  interval_count?: number;
  currency?: string;
}

/** What the picker sends: the rows with a plan, a price only where the person may set one. */
export function planBody(rows: PlanRow[], withPrice: boolean): { plan: string; qty: string; price?: string }[] {
  return rows
    .filter((r) => r.plan)
    .map((r) => {
      const row: { plan: string; qty: string; price?: string } = { plan: r.plan as string, qty: r.qty.trim() || "1" };
      const price = withPrice ? blank(r.price ?? "") : undefined;
      if (price) row.price = price;
      return row;
    });
}

/**
 * The plan picker. `portal`: a customer's own page (only plans offered to customers, no price); `send` makes the call
 * and answers when it is done (it throws the server's refusal).
 */
type Send = (body: { plans: { plan: string; qty: string; price?: string }[]; when: string }, key: string) => Promise<unknown>;

export function ChangePlans({ sub, portal = false, send, onClose }: { sub: Subscription; portal?: boolean; send: Send; onClose: () => void }) {
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="max-h-[92dvh] overflow-y-auto sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>{t("Change plans")}</DialogTitle>
          <DialogDescription>{t("The plans this subscription bills from the change on.")}</DialogDescription>
        </DialogHeader>
        <PlanPicker sub={sub} portal={portal} send={send} onDone={onClose} />
      </DialogContent>
    </Dialog>
  );
}

/** The picker's form: every control a button, a box or a select, reached with the keyboard in order. */
export function PlanPicker({ sub, portal = false, send, onDone }: { sub: Subscription; portal?: boolean; send: Send; onDone: () => void }) {
  const first = sub.plans?.[0]?.plan ?? null;
  const plan = useQuery({
    queryKey: ["erp", "sub-plan", first],
    enabled: !!first && !portal,
    queryFn: ({ signal }) => api.get<Plan>(docPath("SubscriptionPlan", first ?? ""), undefined, signal),
  });
  // A customer chooses among the plans offered to them (they read no plan records of their own).
  const offered = useQuery({
    queryKey: ["erp", "portal", "plans", sub.id],
    enabled: portal,
    queryFn: ({ signal }) => api.get<{ plans: { plan: string; plan_name: string; price?: string | null; max_qty?: string | null }[] }>(`${BASE}/${encodeURIComponent(sub.id)}/plans`, {}, signal),
  });
  const loading = plan.isLoading || offered.isLoading;
  const failed = plan.error ?? offered.error;
  const [rows, setRows] = useState<PlanRow[]>(() =>
    (sub.plans ?? []).map((p) => ({ plan: p.plan, qty: String(p.qty ?? "1"), price: p.price == null ? "" : String(p.price) })),
  );
  const [when, setWhen] = useState<"Now" | "Next Period">(portal ? "Next Period" : "Now");
  const [refused, setRefused] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [key] = useState(() => newKey());
  const filters: Record<string, unknown> = { disabled: false, ...(sub.currency ? { currency: sub.currency } : {}) };
  if (plan.data?.billing_interval) {
    filters.billing_interval = plan.data.billing_interval;
    filters.interval_count = plan.data.interval_count;
  }
  if (portal) filters.offered_to_customers = true;
  const put = (i: number, patch: Partial<PlanRow>) => setRows((all) => all.map((r, j) => (j === i ? { ...r, ...patch } : r)));
  const change = async () => {
    setBusy(true);
    setRefused(null);
    try {
      await send({ plans: planBody(rows, !portal), when }, key);
      toast(when === "Now" ? t("Plans changed") : t("The plans change from the next period"), "success");
      onDone();
    } catch (e) {
      setRefused(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <>
        {loading ? (
          <Loading shape="form" label={t("Loading plans…")} />
        ) : failed ? (
          <LoadFailed error={failed} onRetry={() => void (portal ? offered.refetch() : plan.refetch())} />
        ) : (
          <form
            className="erp-form"
            onSubmit={(e) => {
              e.preventDefault();
              void change();
            }}
          >
            {rows.map((r, i) => (
              <fieldset key={i} className="erp-row">
                <Field label={t("Plan")} htmlFor={`sp-plan-${i}`}>
                  {portal ? (
                    <select id={`sp-plan-${i}`} className="input" value={r.plan ?? ""} onChange={(e) => put(i, { plan: e.target.value || null })}>
                      <option value="">{t("Choose a plan")}</option>
                      {[...(sub.plans ?? []).map((p) => ({ plan: p.plan, plan_name: (p as { plan_name?: string }).plan_name ?? p.plan })), ...(offered.data?.plans ?? [])]
                        .filter((p, j, all) => all.findIndex((x) => x.plan === p.plan) === j)
                        .map((p) => (
                          <option key={p.plan} value={p.plan}>
                            {p.plan_name}
                          </option>
                        ))}
                    </select>
                  ) : (
                    <LinkInput to="SubscriptionPlan" id={`sp-plan-${i}`} value={r.plan} linkFilters={filters} onChange={(id) => put(i, { plan: id })} />
                  )}
                </Field>
                <Field label={t("Quantity")} htmlFor={`sp-qty-${i}`}>
                  {amountInput(r.qty, (v) => put(i, { qty: v }), { id: `sp-qty-${i}`, label: t("Quantity") })}
                </Field>
                {!portal && (
                  <Field label={t("Agreed price")} htmlFor={`sp-price-${i}`} hint={t("The plan's price when empty")}>
                    {amountInput(r.price ?? "", (v) => put(i, { price: v }), { id: `sp-price-${i}`, label: t("Agreed price") })}
                  </Field>
                )}
                <Button type="button" variant="ghost" icon="trash" aria-label={t("Remove this plan")} onClick={() => setRows((all) => all.filter((_, j) => j !== i))} />
              </fieldset>
            ))}
            <Button type="button" variant="ghost" icon="plus" onClick={() => setRows((all) => [...all, { plan: null, qty: "1", price: "" }])}>
              {t("Add a plan")}
            </Button>
              <Field label={t("When")} htmlFor="sp-when">
                <select id="sp-when" className="input" value={when} onChange={(e) => setWhen(e.target.value as "Now" | "Next Period")}>
                  <option value="Now">{t("Now")}</option>
                  <option value="Next Period">{t("Next period")}</option>
                </select>
              </Field>
            {refused && <Alert tone="error">{refused}</Alert>}
            <Button type="submit" disabled={busy || !rows.some((r) => r.plan)}>
              {t("Change")}
            </Button>
          </form>
        )}
    </>
  );
}

/** `/e/Subscription/:id`: the record, with the plan picker one press away. */
export function SubscriptionDesk() {
  const { id = "" } = useParams();
  const qc = useQueryClient();
  const [open, setOpen] = useState(false);
  const sub = useQuery({ queryKey: ["erp", "sub", id], queryFn: ({ signal }) => api.get<Subscription>(docPath("Subscription", id), undefined, signal) });
  const closed = sub.data?.status === "Cancelled" || sub.data?.status === "Completed";
  return (
    <>
      <div className="erp-strip">
        {sub.isLoading ? (
          <Loading shape="form" label={t("Loading the subscription…")} />
        ) : sub.isError ? (
          <LoadFailed error={sub.error} onRetry={() => sub.refetch()} />
        ) : (
          !closed && (
            <Button icon="layers" onClick={() => setOpen(true)}>
              {t("Change plans")}
            </Button>
          )
        )}
      </div>
      <RecordForm entity="Subscription" id={id} />
      {open && sub.data && (
        <ChangePlans
          sub={sub.data}
          send={(body, key) => act("Subscription", id, "change_plans", body, key)}
          onClose={() => {
            setOpen(false);
            void qc.invalidateQueries();
          }}
        />
      )}
    </>
  );
}

// ───────────── "Your subscriptions" on the portal (addons/finance/src/portal.rs) ─────────────

const BASE = "/api/app/finance/portal/subscriptions";

export interface PortalSubscription extends Subscription {
  plans: { plan: string; plan_name?: string; qty: string; price?: string | number | null; customers_may_pause?: boolean }[];
  current_period_start?: string | null;
  current_period_end?: string | null;
  next_invoice_date?: string | null;
  end_date?: string | null;
  cancel_at_period_end?: boolean;
  cancellation_date?: string | null;
  paused_from?: string | null;
  resume_on?: string | null;
  pending_from?: string | null;
  /** A refused or waiting automatic payment (Automatic Payments installed). */
  payment?: { state: string; reason?: string | null; next_try?: string | null; amount?: string } | null;
  can_update_method?: boolean;
}

const TONE: Record<string, Tone> = { Trialling: "blue", Active: "green", Paused: "neutral", "Past Due": "amber", Cancelled: "red", Completed: "neutral" };
const statusWord = (s?: string) =>
  s === "Trialling" ? t("Trialling") : s === "Active" ? t("Active") : s === "Paused" ? t("Paused") : s === "Past Due" ? t("Past due") : s === "Cancelled" ? t("Cancelled") : s === "Completed" ? t("Completed") : isolate(s ?? "");

/** A portal write: its own key, as the endpoint requires (a retry of the same press sends the same one). */
export function portalAct(id: string, action: string, body: Record<string, unknown>, key: string) {
  return api.post(`${BASE}/${encodeURIComponent(id)}/${action}`, body, { idempotencyKey: key });
}

/** One subscription's card: status, plans, dates and notices, and what the person may do with it. */
export function SubscriptionCard({ sub, onChanged }: { sub: PortalSubscription; onChanged: () => void }) {
  const [refused, setRefused] = useState<string | null>(null);
  const [changing, setChanging] = useState(false);
  const live = sub.status !== "Cancelled" && sub.status !== "Completed";
  const run = async (action: string, body: Record<string, unknown> = {}, ask?: { title: string; message: string; label: string }) => {
    if (ask && !(await confirmDialog({ title: ask.title, message: ask.message, confirmLabel: ask.label }))) return;
    setRefused(null);
    try {
      await portalAct(sub.id, action, body, newKey());
      toast(t("Done"), "success");
      onChanged();
    } catch (e) {
      setRefused(errorMessage(e));
    }
  };
  const mayPause = sub.plans.every((p) => p.customers_may_pause);
  const updateMethod = async () => {
    setRefused(null);
    try {
      const r = (await portalAct(sub.id, "payment-method", { return_url: window.location.href }, newKey())) as { setup_url?: string | null };
      if (r.setup_url) window.location.assign(r.setup_url);
    } catch (e) {
      setRefused(errorMessage(e));
    }
  };
  return (
    <article className="erp-card" aria-labelledby={`sub-${sub.id}`}>
      <header className="erp-card-head">
        <h2 id={`sub-${sub.id}`}>{isolate(sub.number ?? "")}</h2>
        <Badge tone={TONE[sub.status ?? ""] ?? "neutral"}>{statusWord(sub.status)}</Badge>
      </header>
      <ul className="erp-lines">
        {sub.plans.map((p) => (
          <li key={p.plan}>
            {isolate(p.plan_name ?? "")} × {isolate(String(p.qty))}
          </li>
        ))}
      </ul>
      {sub.next_invoice_date && <p>{t("Next invoice on {date}", { date: formatDate(sub.next_invoice_date) })}</p>}
      {sub.cancellation_date && <p>{t("Ends on {date}", { date: formatDate(sub.cancellation_date) })}</p>}
      {sub.pending_from && <p>{t("Plans change on {date}", { date: formatDate(sub.pending_from) })}</p>}
      {sub.paused_from && <p>{sub.resume_on ? t("Paused until {date}", { date: formatDate(sub.resume_on) }) : t("Paused from {date}", { date: formatDate(sub.paused_from) })}</p>}
      {sub.payment && (
        <Alert tone={sub.payment.state === "Action Required" ? "warning" : "error"}>
          {sub.payment.state === "Action Required" ? t("Your bank asks you to confirm the payment.") : t("Your payment was refused.")}
          {sub.payment.reason ? ` ${isolate(sub.payment.reason)}` : ""}
          {sub.payment.next_try ? ` ${t("Next try on {date}", { date: formatDate(sub.payment.next_try) })}` : ""}
        </Alert>
      )}
      {refused && <Alert tone="error">{refused}</Alert>}
      {live && (sub.payment || sub.can_update_method) && (
        <div className="erp-actions">
          {sub.payment && <Button onClick={() => void run("pay")}>{t("Pay now")}</Button>}
          {sub.can_update_method && (
            <Button variant="ghost" onClick={() => void updateMethod()}>
              {t("Update payment method")}
            </Button>
          )}
        </div>
      )}
      {live && (
        <div className="erp-actions">
          <Button onClick={() => setChanging(true)}>{t("Change plan")}</Button>
          {!sub.paused_from && mayPause && <Button variant="ghost" onClick={() => void run("pause")}>{t("Pause")}</Button>}
          {sub.paused_from && <Button variant="ghost" onClick={() => void run("resume")}>{t("Resume")}</Button>}
          {sub.cancel_at_period_end ? (
            <Button variant="ghost" onClick={() => void run("keep")}>{t("Keep")}</Button>
          ) : (
            <Button
              variant="ghost"
              onClick={() =>
                void run("cancel", {}, { title: t("Cancel at the period end?"), message: t("It runs to the end of the period it is in, then stops."), label: t("Cancel at period end") })
              }
            >
              {t("Cancel at period end")}
            </Button>
          )}
        </div>
      )}
      {changing && (
        <ChangePlans
          sub={sub}
          portal
          send={(body, key) => portalAct(sub.id, "change", { plans: body.plans, when: body.when }, key)}
          onClose={() => {
            setChanging(false);
            onChanged();
          }}
        />
      )}
    </article>
  );
}

/** What the list shows: loading, a failure, not available (Finance not installed), none, or the cards. */
export function SubscriptionsView({ loading, error, subs, onRetry, onChanged }: { loading?: boolean; error?: unknown; subs?: PortalSubscription[]; onRetry?: () => void; onChanged?: () => void }) {
  if (loading) return <Loading label={t("Loading your subscriptions…")} />;
  if (error instanceof ApiError && error.status === 404) return <StatePanel kind="empty" title={t("Not available")}>{t("Subscriptions are not offered here.")}</StatePanel>;
  if (error) return <LoadFailed error={error} onRetry={onRetry} />;
  if (!subs?.length) return <StatePanel kind="empty" title={t("You have no subscriptions")} />;
  return (
    <div className="erp-cards">
      {subs.map((s) => (
        <SubscriptionCard key={s.id} sub={s} onChanged={onChanged ?? (() => {})} />
      ))}
    </div>
  );
}

/** `/portal/subscriptions/`: the person's subscriptions. */
export function PortalSubscriptions() {
  useShellTitle(t("Your subscriptions"));
  const q = useQuery({ queryKey: ["erp", "portal", "subscriptions"], queryFn: ({ signal }) => api.get<{ subscriptions: PortalSubscription[] }>(BASE, {}, signal) });
  return (
    <div className="erp-page">
      <h1>{t("Your subscriptions")}</h1>
      <SubscriptionsView loading={q.isLoading} error={q.error} subs={q.data?.subscriptions} onRetry={() => q.refetch()} onChanged={() => q.refetch()} />
    </div>
  );
}
