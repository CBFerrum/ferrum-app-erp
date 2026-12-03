// A subscription's page (Finance, addons/finance/src/subscription.rs): its record, and a plan picker that changes
// its plans now or from the next period. The picker offers only plans billed on the subscription's interval and in
// its currency (one interval and currency is the server's rule too); the server's words are shown when it refuses.

import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { useParams } from "react-router";
import { api, docPath, errorMessage, newKey, t } from "@ferrum/client";
import { Alert, Button, Field, toast } from "@ferrum/kit";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@ferrum/kit/primitives";
import { FormView, LinkInput } from "@ferrum/records";
import { act, amountInput, blank } from "./desk";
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
export function ChangePlans({
  sub,
  portal = false,
  send,
  onClose,
}: {
  sub: Subscription;
  portal?: boolean;
  send: (body: { plans: { plan: string; qty: string; price?: string }[]; when: string }, key: string) => Promise<unknown>;
  onClose: () => void;
}) {
  const first = sub.plans?.[0]?.plan ?? null;
  const plan = useQuery({
    queryKey: ["erp", "sub-plan", first],
    enabled: !!first && !portal,
    queryFn: ({ signal }) => api.get<Plan>(docPath("SubscriptionPlan", first ?? ""), undefined, signal),
  });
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
      toast.success(when === "Now" ? t("Plans changed") : t("The plans change from the next period"));
      onClose();
    } catch (e) {
      setRefused(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="max-h-[92dvh] overflow-y-auto sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>{t("Change plans")}</DialogTitle>
          <DialogDescription>{t("The plans this subscription bills from the change on.")}</DialogDescription>
        </DialogHeader>
        {plan.isLoading ? (
          <Loading shape="form" label={t("Loading plans…")} />
        ) : plan.isError ? (
          <LoadFailed error={plan.error} onRetry={() => plan.refetch()} />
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
                  <LinkInput to="SubscriptionPlan" id={`sp-plan-${i}`} value={r.plan} linkFilters={filters} onChange={(id) => put(i, { plan: id })} />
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
            {!portal && (
              <Field label={t("When")} htmlFor="sp-when">
                <select id="sp-when" className="input" value={when} onChange={(e) => setWhen(e.target.value as "Now" | "Next Period")}>
                  <option value="Now">{t("Now")}</option>
                  <option value="Next Period">{t("Next period")}</option>
                </select>
              </Field>
            )}
            {refused && <Alert tone="danger">{refused}</Alert>}
            <Button type="submit" disabled={busy || !rows.some((r) => r.plan)}>
              {t("Change")}
            </Button>
          </form>
        )}
      </DialogContent>
    </Dialog>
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
      <FormView />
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
