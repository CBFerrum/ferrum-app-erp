-- A span a subscription was paused, claimed so that it is never billed and left out of later adjustments
-- (src/subscription.rs, resume). Days paid elsewhere (prepaid_until) are claimed with paused = false and no invoice.
alter table fin_subscription_period add column if not exists paused boolean not null default false;
-- A customer's subscriptions (access checks, the portal) without scanning every one.
create index if not exists fin_subscription_customer on e_subscription (tenant_id, customer);
-- Each plan change a customer makes (portal, store): at most five a day per subscription (src/subscription.rs,
-- change_plans), counted under the subscription's row lock.
create table if not exists fin_customer_change (
  tenant_id uuid not null references tenant(id) on delete cascade,
  subscription_id uuid not null,
  at timestamptz not null default clock_timestamp(),
  foreign key (tenant_id, subscription_id) references e_subscription (tenant_id, id) on delete cascade
);
create index if not exists fin_customer_change_of on fin_customer_change (tenant_id, subscription_id, at);
alter table fin_customer_change enable row level security;
alter table fin_customer_change force row level security;
create policy tenant_isolation on fin_customer_change using (tenant_id = (select ferrum_tenant()) or (select ferrum_is_system()))
  with check (tenant_id = (select ferrum_tenant()) or (select ferrum_is_system()));
