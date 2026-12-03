-- Plans that give an access, for holds() (src/access.rs).
create index if not exists fin_plan_access on e_subscription_plan__access (tenant_id, access);
