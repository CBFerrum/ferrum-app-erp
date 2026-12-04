// "Your subscriptions" (addons/finance/src/portal.rs) and the plan picker, rendered to HTML.

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { renderToString } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { describe, expect, it } from "vitest";
import { ApiError } from "@ferrum/client";
import { PlanPicker, PortalSubscriptions, SubscriptionsView, type PortalSubscription } from "./Subscriptions";

const sub: PortalSubscription = {
  id: "s1",
  number: "SUB-00001",
  status: "Active",
  currency: "INR",
  next_invoice_date: "2026-12-01",
  plans: [{ plan: "p1", plan_name: "Gym Monthly", qty: "1", price: "100", customers_may_pause: true }],
};

function html(node: ReactNode, data?: Record<string, unknown>, at = "/") {
  const qc = new QueryClient({ defaultOptions: { queries: { retryOnMount: false } } });
  for (const [k, v] of Object.entries(data ?? {})) qc.setQueryData(JSON.parse(k), v);
  return renderToString(
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={[at]}>{node}</MemoryRouter>
    </QueryClientProvider>,
  );
}
const text = (h: string) => h.replace(/<[^>]+>/g, " ").replace(/&amp;/g, "&").replace(/\s+/g, " ");

describe("your subscriptions", () => {
  it("renders_the_list_under_the_portal_route", () => {
    const h = text(html(<PortalSubscriptions />, { [JSON.stringify(["erp", "portal", "subscriptions"])]: { subscriptions: [sub] } }, "/portal/subscriptions/"));
    expect(h).toContain("Your subscriptions");
    expect(h).toContain("SUB-00001");
    expect(h).toContain("Gym Monthly");
    expect(h).toContain("Change plan");
    expect(h).toContain("Cancel at period end");
    expect(h).toContain("Pause");
  });

  it("shows_empty_error_and_unavailable", () => {
    expect(text(html(<SubscriptionsView subs={[]} />))).toContain("You have no subscriptions");
    expect(text(html(<SubscriptionsView error={new ApiError(404, "not_found", "not found")} />))).toContain("Not available");
    expect(text(html(<SubscriptionsView error={new ApiError(500, "internal", "it broke")} onRetry={() => {}} />))).not.toContain("You have no subscriptions");
    expect(html(<SubscriptionsView loading />)).toContain("Loading your subscriptions");
  });

  it("change_plan_dialog_is_keyboard_reachable", () => {
    const offered = { [JSON.stringify(["erp", "portal", "plans", "s1"])]: { plans: [{ plan: "p2", plan_name: "Gym and Pool", price: "150" }] } };
    const h = html(<PlanPicker sub={sub} portal send={async () => {}} onDone={() => {}} />, offered);
    // Every control is a native one in the tab order: no tabindex below zero, each with its label.
    expect(h).not.toMatch(/tabindex="-1"/);
    expect(h).toMatch(/<label[^>]*for="sp-plan-0"/);
    expect(h).toMatch(/<select[^>]*id="sp-plan-0"/);
    expect(h).toMatch(/<label[^>]*for="sp-qty-0"/);
    expect(text(h)).toContain("Gym and Pool");
    expect(h).not.toContain("sp-price-0");
    expect(h).toMatch(/<button[^>]*type="submit"/);
  });

  it("shows_the_refused_payment_banner", () => {
    const refused = { ...sub, payment: { state: "Failed", reason: "card declined", next_try: "2026-12-08", amount: "100" } };
    const h = text(html(<SubscriptionsView subs={[refused]} />));
    expect(h).toContain("Your payment was refused.");
    expect(h).toContain("card declined");
    expect(h).toContain("Pay now");
  });

  it("pay_now_and_update_method_are_keyboard_reachable", () => {
    const h = html(<SubscriptionsView subs={[{ ...sub, payment: { state: "Action Required" }, can_update_method: true }]} />);
    for (const label of ["Pay now", "Update payment method"]) {
      expect(h).toMatch(new RegExp(`<button(?![^>]*tabindex="-1")[^>]*>(<[^>]+>)*${label}`));
    }
    expect(text(html(<SubscriptionsView subs={[sub]} />))).not.toContain("Update payment method");
  });
});
