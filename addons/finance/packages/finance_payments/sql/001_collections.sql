-- An event about an older try's payment found without a scan (src/collection.rs, outcome).
create index if not exists fpay_collection_try_intent on e_collection__tries (tenant_id, payment_intent);
