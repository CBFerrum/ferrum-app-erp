-- Standard cost (erp-11): a company's standard for an item, written only by a submitted Standard Cost Update and read
-- by the stock engine under a lock (docs/standard-cost.md). Never edit 001_stock.sql.
create table if not exists standard_cost (
  tenant_id uuid not null,
  company_id uuid not null,
  item_id uuid not null,
  rate numeric(28,12) not null check (rate >= 0),
  set_by uuid,
  updated_at timestamptz not null default now(),
  primary key (tenant_id, company_id, item_id),
  foreign key (tenant_id, company_id) references e_company (tenant_id, id),
  foreign key (tenant_id, item_id) references e_item (tenant_id, id)
);

alter table standard_cost enable row level security;
alter table standard_cost force row level security;
do $$
begin
  if not exists (select 1 from pg_policies where tablename = 'standard_cost' and policyname = 'tenant_isolation') then
    create policy tenant_isolation on standard_cost using (tenant_id = (select ferrum_tenant()) or (select ferrum_is_system()))
      with check (tenant_id = (select ferrum_tenant()) or (select ferrum_is_system()));
  end if;
end $$;

-- A move of value alone that set a standard-cost balance to its standard names the account its difference was booked to,
-- so cancelling the document takes it back to the same account.
alter table stock_move add column if not exists variance_account uuid;
