//! Every country of the engine end to end against a real PostgreSQL
//! (`FERRUM_COUNTRIES_TEST_DATABASE_URL`, default
//! `postgres://ferrum:ferrum@localhost:5432/ferrum_countries_test`; reset first): one workspace per
//! country with its package, a company there selling at home and abroad, buying at home, buying
//! services from abroad, and its return.

#[path = "../../../tests/common/chart.rs"]
mod chart;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post, put};
use axum::{Form, Json, Router};
use base64::Engine;
use ferrum_kernel::tenant::NewTenant;
use ferrum_kernel::{Ctx, Db, DbConfig, Doc, EventSink, HookRegistry, Kernel, KernelSettings, ListQuery};
use ferrum_meta::Catalog;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

fn obj(v: Value) -> Doc {
    v.as_object().cloned().unwrap()
}

fn dec(v: &Value) -> Decimal {
    match v {
        Value::String(s) => Decimal::from_str(s).unwrap(),
        Value::Null => Decimal::ZERO,
        other => Decimal::from_str(&other.to_string()).unwrap(),
    }
}

fn uid(doc: &Doc) -> Uuid {
    doc["id"].as_str().unwrap().parse().unwrap()
}

macro_rules! each_app {
    ($f:ident) => {
        $f!(ferrum_countries::ae);
        $f!(ferrum_countries::ar);
        $f!(ferrum_countries::au);
        $f!(ferrum_countries::ch);
        $f!(ferrum_countries::cl);
        $f!(ferrum_countries::cn);
        $f!(ferrum_countries::co);
        $f!(ferrum_countries::eg);
        $f!(ferrum_countries::id);
        $f!(ferrum_countries::il);
        $f!(ferrum_countries::jp);
        $f!(ferrum_countries::ke);
        $f!(ferrum_countries::kr);
        $f!(ferrum_countries::mx);
        $f!(ferrum_countries::my);
        $f!(ferrum_countries::ng);
        $f!(ferrum_countries::nz);
        $f!(ferrum_countries::pe);
        $f!(ferrum_countries::ph);
        $f!(ferrum_countries::sa);
        $f!(ferrum_countries::sg);
        $f!(ferrum_countries::th);
        $f!(ferrum_countries::tr);
        $f!(ferrum_countries::vn);
        $f!(ferrum_countries::za);
    };
}

async fn fresh_kernel() -> Arc<Kernel> {
    let url = std::env::var("FERRUM_COUNTRIES_TEST_DATABASE_URL").unwrap_or_else(|_| "postgres://ferrum:ferrum@localhost:5432/ferrum_countries_test".into());
    let db = Db::connect(DbConfig { url: url.clone(), max_connections: 10, ..Default::default() }).await.expect("connect");
    sqlx::raw_sql("drop schema if exists vault cascade; drop schema if exists public cascade; create schema public;").execute(&db.pool).await.expect("reset");
    ferrum_kernel::vault::open(&db, opener(&url), false).await.expect("the vault");
    let mut packages = ferrum_domain::packages().expect("the shared packages");
    packages.extend(ferrum_app_erp::packages().expect("ERP's packages"));
    let mut hooks = HookRegistry::default();
    ferrum_domain::register(&mut hooks);
    let erp_packages: Vec<String> = ferrum_app_erp::packages().unwrap().iter().map(|p| p.name().to_string()).collect();
    hooks.app("erp", &[], ferrum_app_erp::register);
    hooks.own("erp", &erp_packages);
    macro_rules! add {
        ($app:path) => {{
            use $app as app;
            packages.extend(app::packages().expect("a country's package"));
            let names: Vec<String> = app::packages().unwrap().iter().map(|p| p.name().to_string()).collect();
            // As the server registers it: as itself (its id is its package's), owning its package.
            hooks.app(app::PACKAGE, &names, |h| app::register(h));
            hooks.own(app::PACKAGE, &names);
            for source in app::reports() {
                ferrum_domain::reports::add_source(source);
            }
        }};
    }
    each_app!(add);
    let catalog = Catalog::from_packages(packages).expect("catalog");
    let plugins = ferrum_plugins::PluginHost::new(false).expect("plugin host");
    hooks.register("*", Arc::new(ferrum_plugins::PluginHook(plugins)));
    // The fake services listen on a local address, which only a development server calls.
    let settings = KernelSettings { webhooks_allow_private: true, ..Default::default() };
    Kernel::boot(db, catalog, hooks, settings, None).await.expect("boot")
}

/// A country's scenario: its name, currency, a registration number, the categories of the goods
/// and of the services sold and bought, a setting the company needs for the reverse charge, and
/// the return with the boxes to check given the tax on the sale (T), on the purchase (I) and
/// reverse-charged (R).
struct Case {
    code: &'static str,
    country: &'static str,
    currency: &'static str,
    number: &'static str,
    goods: Option<&'static str>,
    services: Option<&'static str>,
    company: Value,
    /// Its return: the report, or the definition its add-on seeds when `definition`.
    report: &'static str,
    t: i64,
    i: i64,
    r: i64,
    boxes: &'static [(&'static str, i64)],
    /// The local customer's own fields, and for PINT countries what its e-invoice says.
    buyer: Value,
    pint: Option<&'static [&'static str]>,
    definition: bool,
}

fn cases() -> Vec<Case> {
    let c = |code, country, currency, number, goods, services, company: Value, report, t, i, r, boxes| Case {
        code,
        country,
        currency,
        number,
        goods,
        services,
        company,
        report,
        t,
        i,
        r,
        boxes,
        buyer: json!({}),
        pint: None,
        definition: false,
    };
    let mut all = vec![
        c(
            "sg",
            "Singapore",
            "SGD",
            "201912345K",
            None,
            None,
            json!({"sg_reverse_charge": true}),
            "Singapore GST F5",
            9,
            9,
            9,
            &[("1", 200), ("2", 100), ("6", 18), ("7", 18), ("8", 0), ("14", 100)],
        ),
        c(
            "my",
            "Malaysia",
            "MYR",
            "W10-1808-32000001",
            Some("Sales Tax 10%"),
            Some("Service Tax"),
            json!({}),
            "Malaysia SST-02",
            10,
            0,
            8,
            &[("ST", 10), ("ITST", 8), ("TOTAL", 18)],
        ),
        c(
            "id",
            "Indonesia",
            "IDR",
            "0012345678901000",
            None,
            None,
            json!({}),
            "Indonesia SPT Masa PPN",
            11,
            11,
            11,
            &[("PK", 11), ("JLN", 11), ("PM", 22), ("KB", 0)],
        ),
        c(
            "th",
            "Thailand",
            "THB",
            "0105536112014",
            None,
            None,
            json!({}),
            "Thailand PP 30",
            7,
            7,
            7,
            &[("1", 200), ("4", 100), ("5", 7), ("7", 14), ("8", 0), ("9", 7)],
        ),
        c(
            "ph",
            "Philippines",
            "PHP",
            "123456789000",
            None,
            None,
            json!({}),
            "Philippines 2550Q",
            12,
            12,
            12,
            &[("VS", 100), ("OT", 12), ("IT", 24), ("NV", -12)],
        ),
        c(
            "vn",
            "Vietnam",
            "VND",
            "0101234567",
            None,
            None,
            json!({}),
            "Vietnam 01/GTGT",
            10,
            10,
            10,
            &[("[29]", 100), ("[32]", 100), ("[35]", 10), ("[24]", 20), ("[36]", -10)],
        ),
        c(
            "sa",
            "Saudi Arabia",
            "SAR",
            "310123456700003",
            None,
            None,
            json!({}),
            "Saudi Arabia VAT Return",
            15,
            15,
            15,
            &[("1 VAT", 15), ("4", 100), ("9 VAT", 15), ("13", 0)],
        ),
        c(
            "ae",
            "United Arab Emirates",
            "AED",
            "100123456789003",
            None,
            None,
            json!({"ae_emirate": "Dubai"}),
            "ae_vat201",
            5,
            5,
            5,
            &[("1a", 0), ("1b", 100), ("3", 100), ("4", 100), ("12", 10), ("13", 10), ("14", 0)],
        ),
        c(
            "au",
            "Australia",
            "AUD",
            "51824753556",
            None,
            None,
            json!({"au_reverse_charge": true}),
            "au_bas_gst",
            10,
            10,
            10,
            &[("G1", 210), ("G2", 100), ("1A", 20), ("1B", 20)],
        ),
        c(
            "nz",
            "New Zealand",
            "NZD",
            "49091850",
            None,
            None,
            json!({"nz_reverse_charge": true}),
            "New Zealand GST101A",
            15,
            15,
            15,
            &[("5", 215), ("6", 100), ("8", 15), ("15", 0)],
        ),
        c(
            "jp",
            "Japan",
            "JPY",
            "T7000012050002",
            None,
            None,
            json!({"jp_reverse_charge": true}),
            "Japan Consumption Tax Return",
            10,
            10,
            10,
            &[("S10", 100), ("EXP", 100), ("T10", 20), ("I10", 20), ("NET", 0)],
        ),
        c("mx", "Mexico", "MXN", "ABC680524P76", None, None, json!({}), "mx_iva", 16, 16, 16, &[("G16", 100), ("IVA-T", 16), ("IVA", 16)]),
        c(
            "cn",
            "China",
            "CNY",
            "91350100M000100Y43",
            None,
            Some("6%"),
            json!({}),
            "China VAT Return",
            13,
            13,
            6,
            &[("13", 100), ("EXP", 100), ("OUT", 13), ("IN", 19), ("DUE", -6)],
        ),
    ];
    // Peppol PINT: the company's address and Peppol on submit; the local customer's number.
    let pint: [(&str, Value, &'static [&'static str]); 5] = [
        (
            "sg",
            json!({"sg_gst_number": "53123456A"}),
            &[
                "<cbc:CustomizationID>urn:peppol:pint:billing-1@sg-1</cbc:CustomizationID>",
                "<cbc:ProfileID>urn:peppol:bis:billing</cbc:ProfileID>",
                "<cbc:EndpointID schemeID=\"0195\">201912345K</cbc:EndpointID>",
                "<cbc:ID>SR</cbc:ID><cbc:Percent>9</cbc:Percent><cac:TaxScheme><cbc:ID>GST</cbc:ID>",
            ],
        ),
        (
            "au",
            json!({"au_abn": "53004085616"}),
            &[
                "<cbc:CustomizationID>urn:peppol:pint:billing-1@aunz-1</cbc:CustomizationID>",
                "<cbc:EndpointID schemeID=\"0151\">51824753556</cbc:EndpointID>",
                "<cbc:EndpointID schemeID=\"0151\">53004085616</cbc:EndpointID>",
                "<cbc:ID>S</cbc:ID><cbc:Percent>10</cbc:Percent><cac:TaxScheme><cbc:ID>GST</cbc:ID>",
            ],
        ),
        (
            "nz",
            json!({"nz_peppol_id": "0088:9429041000000"}),
            &[
                "<cbc:CustomizationID>urn:peppol:pint:billing-1@aunz-1</cbc:CustomizationID>",
                "<cbc:EndpointID schemeID=\"0088\">9429041000000</cbc:EndpointID>",
                "<cbc:ID>S</cbc:ID><cbc:Percent>15</cbc:Percent>",
            ],
        ),
        (
            "jp",
            json!({"jp_registration_number": "T1180301018771"}),
            &[
                "<cbc:CustomizationID>urn:peppol:pint:billing-1@jp-1</cbc:CustomizationID>",
                "<cbc:EndpointID schemeID=\"0221\">T1180301018771</cbc:EndpointID>",
                "<cbc:ID>S</cbc:ID><cbc:Percent>10</cbc:Percent><cac:TaxScheme><cbc:ID>VAT</cbc:ID>",
            ],
        ),
        (
            "ae",
            json!({"ae_trn": "100987654321003"}),
            &[
                "<cbc:CustomizationID>urn:peppol:pint:billing-1@ae-1</cbc:CustomizationID>",
                "<cbc:ProfileExecutionID>00000000</cbc:ProfileExecutionID>",
                "<cbc:EndpointID schemeID=\"0235\">1009876543</cbc:EndpointID>",
                "<cbc:ID>S</cbc:ID><cbc:Percent>5</cbc:Percent>",
            ],
        ),
    ];
    // South Korea: a country described as data (erp-6), taxed by the same engine. Its company pays VAT by proxy on
    // services from abroad, which it cannot deduct.
    all.push(c(
        "kr",
        ferrum_domain::countries::name_of("KR").expect("Korea's name"),
        "KRW",
        "123-45-67890",
        None,
        None,
        json!({"kr_proxy_payment": true}),
        "South Korea VAT Return",
        10,
        10,
        10,
        &[("STD", 100), ("EXP", 100), ("OUT_TAX", 10), ("IN_TAX", 10), ("RC", 100), ("RC_TAX", 10), ("PAYABLE", 0), ("REFUNDABLE", 0)],
    ));
    // erp-7: four more countries as data (Switzerland's 8.1% gives no whole tax on 100: its rates and numbers are its
    // unit test's). South Africa's company declares VAT on imported services; the others always reverse-charge.
    for (code, cc, currency, number, company, report, rate) in [
        ("tr", "TR", "TRY", "1234567890", json!({}), "Turkey KDV Return (No. 1)", 20),
        ("za", "ZA", "ZAR", "4123456789", json!({"za_imported_services": true}), "South Africa VAT201", 15),
        ("il", "IL", "ILS", "123456782", json!({}), "Israel VAT Periodic Report", 18),
        ("eg", "EG", "EGP", "123456789", json!({}), "Egypt VAT Return", 14),
        // erp-8 (Nigeria's 7.5% gives no whole tax on 100: its rates and numbers are its unit test's).
        ("ke", "KE", "KES", "P051234567X", json!({}), "Kenya VAT Return (VAT3)", 16),
        ("cl", "CL", "CLP", "12.345.678-5", json!({}), "Chile Formulario 29 (IVA)", 19),
        ("co", "CO", "COP", "900.123.456-8", json!({}), "Colombia IVA (Formulario 300)", 19),
        ("ar", "AR", "ARS", "20-12345678-6", json!({}), "Argentina IVA (F. 2002)", 21),
        ("pe", "PE", "PEN", "20100123453", json!({}), "Peru IGV (Formulario 621)", 18),
    ] {
        let boxes: &'static [(&'static str, i64)] = Box::leak(
            vec![("STD", 100), ("EXP", 100), ("OUT_TAX", rate), ("IN_TAX", rate), ("RC", 100), ("RC_TAX", rate), ("PAYABLE", 0), ("REFUNDABLE", 0)]
                .into_boxed_slice(),
        );
        let name = ferrum_domain::countries::name_of(cc).expect("the country's name");
        all.push(c(code, name, currency, number, None, None, company, report, rate, rate, rate, boxes));
    }
    for code in ["sg", "my", "id", "th", "ph", "vn", "sa", "nz", "jp", "cn", "kr", "tr", "za", "il", "eg", "ke", "cl", "co", "ar", "pe"] {
        all.iter_mut().find(|c| c.code == code).unwrap().definition = true;
    }
    for (code, buyer, expect) in pint {
        let case = all.iter_mut().find(|c| c.code == code).unwrap();
        let company = case.company.as_object_mut().unwrap();
        for (f, v) in [("street", json!("1 Main Road")), ("city", json!("Capital")), ("postal_code", json!("100001")), ("peppol_on_submit", json!(true))] {
            company.insert(format!("{code}_{f}"), v);
        }
        if code == "nz" {
            company.insert("nz_peppol_id".into(), json!("0088:9429041000001"));
        }
        case.buyer = buyer;
        case.pint = Some(expect);
    }
    all
}

/// A document a country's return scenario adds: a sale (or purchase) to (or from) a party at home
/// or abroad, of one of each (goods or services, category).
type Extra = (&'static str, bool, &'static [(&'static str, Option<&'static str>)]);

/// What gives every box of a country's return a figure, beside the sale at home and abroad, the
/// purchase at home, the services from abroad and a credit note.
fn extras(code: &str) -> Vec<Extra> {
    let mut all: Vec<Extra> = vec![
        ("SalesInvoice", false, &[("Goods", None)]),
        ("SalesInvoice", false, &[("Goods", None)]),
        ("SalesInvoice", false, &[("Goods", Some("Zero Rated"))]),
        ("SalesInvoice", false, &[("Goods", Some("Exempt"))]),
        ("SalesInvoice", false, &[("Goods", Some("Out of Scope"))]),
        ("PurchaseInvoice", false, &[("Goods", Some("Zero Rated"))]),
        ("PurchaseInvoice", false, &[("Goods", Some("Exempt"))]),
    ];
    all.extend(match code {
        "my" => vec![
            ("SalesInvoice", false, &[("Goods", Some("Sales Tax 5%"))][..]),
            ("SalesInvoice", false, &[("Services", Some("Service Tax"))]),
            ("SalesInvoice", false, &[("Services", Some("Service Tax 6%"))]),
            ("SalesInvoice", false, &[("Goods", Some("Sales Tax 10%")), ("Services", Some("Service Tax"))]),
        ],
        "th" => vec![("SalesInvoice", false, &[("Goods", None)][..]), ("SalesInvoice", false, &[("Goods", None)])],
        "id" => vec![("SalesInvoice", false, &[("Goods", Some("Luxury"))][..]), ("PurchaseInvoice", false, &[("Goods", Some("Luxury"))])],
        "vn" => vec![
            ("SalesInvoice", false, &[("Goods", Some("Standard (Reduced to 8%)"))][..]),
            ("SalesInvoice", false, &[("Goods", Some("Reduced 5%"))]),
            ("PurchaseInvoice", false, &[("Goods", Some("Standard (Reduced to 8%)"))]),
            ("PurchaseInvoice", false, &[("Goods", Some("Reduced 5%"))]),
        ],
        "jp" => vec![
            ("SalesInvoice", false, &[("Goods", Some("Reduced"))][..]),
            ("PurchaseInvoice", false, &[("Goods", Some("Reduced"))]),
            ("SalesInvoice", false, &[("Goods", Some("Standard")), ("Goods", Some("Reduced"))]),
        ],
        "cn" => vec![
            ("SalesInvoice", false, &[("Goods", Some("9%"))][..]),
            ("SalesInvoice", false, &[("Services", Some("6%"))]),
            ("PurchaseInvoice", false, &[("Goods", Some("9%"))]),
            ("PurchaseInvoice", false, &[("Services", Some("6%"))]),
        ],
        _ => vec![],
    });
    all
}

/// Every box of a moved country's return once the extras are in, beside the helper boxes they sum.
fn full(code: &str) -> &'static [(&'static str, &'static str)] {
    match code {
        "sg" => &[("1", "300"), ("2", "200"), ("3", "100"), ("4", "600"), ("5", "300"), ("6", "27"), ("7", "18"), ("8", "9"), ("13", "600"), ("14", "100")],
        "my" => &[
            ("ST10", "100"),
            ("ST5", "100"),
            ("ST", "15"),
            ("SV8", "200"),
            ("SV6", "100"),
            ("SV", "22"),
            ("ITS", "100"),
            ("ITST", "8"),
            ("EX", "300"),
            ("TOTAL", "45"),
        ],
        "id" => &[("A1", "200"), ("A2", "300"), ("A3", "100"), ("PK", "34"), ("JLN", "11"), ("PM", "34"), ("KB", "11")],
        "kr" => &[
            ("STD", "200"),
            ("ZR", "100"),
            ("EXP", "100"),
            ("EXM", "100"),
            ("OUT_TAX", "20"),
            ("IN_BASE", "100"),
            ("IN_TAX", "10"),
            ("RC", "100"),
            ("RC_TAX", "10"),
            ("PAYABLE", "10"),
            ("REFUNDABLE", "0"),
        ],
        "th" => &[("1", "700"), ("2", "200"), ("3", "100"), ("4", "400"), ("5", "28"), ("6", "200"), ("7", "14"), ("8", "14"), ("9", "0")],
        "ph" => &[("VS", "200"), ("ZR", "200"), ("EX", "100"), ("TS", "500"), ("OT", "24"), ("DP", "100"), ("NR", "100"), ("IT", "24"), ("NV", "0")],
        // Exempt sales are in [26] and [34]: the return in Rust left them out, taking Vietnam's exemption
        // reason ("Not subject to VAT") for the mark of a line on a row its category is not on.
        "vn" => &[
            ("[23]", "500"),
            ("[24]", "33"),
            ("[25]", "33"),
            ("[26]", "200"),
            ("[29]", "200"),
            ("[30]", "100"),
            ("[31]", "5"),
            ("[32]", "300"),
            ("[32a]", "100"),
            ("[33]", "28"),
            ("[34]", "800"),
            ("[35]", "33"),
            ("[36]", "0"),
        ],
        "sa" => &[
            ("1", "200"),
            ("1 VAT", "30"),
            ("3", "100"),
            ("4", "100"),
            ("5", "100"),
            ("6", "500"),
            ("6 VAT", "30"),
            ("7", "100"),
            ("7 VAT", "15"),
            ("9", "100"),
            ("9 VAT", "15"),
            ("10", "100"),
            ("11", "100"),
            ("12", "400"),
            ("12 VAT", "30"),
            ("13", "15"),
        ],
        "nz" => &[
            ("5", "430"),
            ("6", "200"),
            ("7", "230"),
            ("8", "30"),
            ("9", "15"),
            ("10", "45"),
            ("11", "115"),
            ("12", "15"),
            ("13", "15"),
            ("14", "30"),
            ("15", "15"),
        ],
        "jp" => &[
            ("S10", "300"),
            ("S8", "200"),
            ("EXP", "200"),
            ("NT", "100"),
            ("RC", "100"),
            ("T10", "40"),
            ("T8", "16"),
            ("I10", "20"),
            ("I8", "8"),
            ("N", "22"),
            ("L", "6"),
            ("NET", "28"),
        ],
        "cn" => &[("13", "200"), ("9", "100"), ("6", "100"), ("S", "0"), ("EXP", "200"), ("EX", "100"), ("OUT", "41"), ("IN", "34"), ("DUE", "7")],
        _ => &[],
    }
}

/// A company's return over all its documents: its definition's boxes worked out on a draft Tax
/// Return for the month, or its report's.
async fn returned(k: &Arc<Kernel>, ctx: &Ctx, case: &Case, cid: Uuid) -> HashMap<String, Decimal> {
    let today = ctx.today();
    let first = chrono::NaiveDate::from_ymd_opt(chrono::Datelike::year(&today), chrono::Datelike::month(&today), 1).unwrap();
    if case.definition {
        let q = ListQuery { filters: ferrum_kernel::query::parse_filters(&json!({"definition_name": case.report})).unwrap(), ..Default::default() };
        let def =
            k.list(ctx, "TaxReturnDefinition", &q).await.unwrap().rows.into_iter().next().unwrap_or_else(|| panic!("{}: {} is seeded", case.code, case.report));
        let ret = k
            .insert(ctx, "TaxReturn", obj(json!({"definition": def["id"], "company": cid.to_string(), "from_date": first.to_string()})))
            .await
            .unwrap_or_else(|e| panic!("{}: the return: {e:?}", case.code));
        return ret["boxes"].as_array().unwrap().iter().map(|b| (b["code"].as_str().unwrap().to_string(), dec(&b["value"]))).collect();
    }
    let p: HashMap<String, String> = [("company", cid.to_string()), ("from_date", "2000-01-01".to_string()), ("to_date", "2100-12-31".to_string())]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
    let report = ferrum_domain::reports::run(k, ctx, case.report, &p).await.unwrap_or_else(|e| panic!("{}: {}: {e:?}", case.code, case.report));
    report["rows"].as_array().unwrap().iter().map(|r| (r["box"].as_str().unwrap().to_string(), dec(&r["amount"]))).collect()
}

fn check(tag: &str, got: &HashMap<String, Decimal>, want: &[(&str, &str)]) {
    for (b, v) in want {
        assert_eq!(got.get(*b).copied(), Some(Decimal::from_str(v).unwrap()), "{tag}: box {b} of {got:?}");
    }
}

/// What opens the test's vault: the database password of `url`, with Argon2id kept cheap for tests.
fn opener(url: &str) -> ferrum_kernel::vault::Opener {
    ferrum_kernel::vault::Opener {
        database_url: url.to_string(),
        file: "/nonexistent/root.key".into(),
        kdf: ferrum_kernel::vault::Kdf { m_kib: 64, t: 1, p: 1 },
        ..Default::default()
    }
}

#[test]
fn countries_end_to_end() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().thread_stack_size(16 << 20).build().unwrap();
    rt.block_on(async { tokio::spawn(scenario()).await.unwrap() });
}

async fn scenario() {
    let calls: Calls = Arc::default();
    let lhdn = fake_myinvois(calls.clone()).await;
    // SAFETY: set before any connector runs, in this test's own process.
    unsafe { std::env::set_var("FERRUM_MY_MYINVOIS_URL", &lhdn) };
    let k = fresh_kernel().await;
    for case in cases() {
        run(&k, &case).await;
    }
    myinvois(&k, &calls, &lhdn).await;
}

type Calls = Arc<Mutex<Vec<(String, Value)>>>;

/// Set: the fake LHDN does the next submission or cancellation, then never answers (the replica asking dies first).
static HANG: Mutex<Option<Arc<tokio::sync::Notify>>> = Mutex::new(None);
/// Submissions the fake LHDN refuses with 429 before taking any.
static THROTTLE: Mutex<usize> = Mutex::new(0);

async fn answered<T>(answer: T) -> T {
    let died = HANG.lock().unwrap().take();
    if let Some(died) = died {
        died.notify_one();
        std::future::pending::<()>().await;
    }
    answer
}

/// LHDN's MyInvois as far as Ferrum uses it: tokens for the right client, submissions accepted
/// and validated, cancellations.
async fn fake_myinvois(calls: Calls) -> String {
    async fn token(Form(form): Form<HashMap<String, String>>) -> (StatusCode, Json<Value>) {
        if form.get("client_id").map(String::as_str) != Some("ferrum-client") || form.get("grant_type").map(String::as_str) != Some("client_credentials") {
            return (StatusCode::BAD_REQUEST, Json(json!({"error": "invalid_client"})));
        }
        (StatusCode::OK, Json(json!({"access_token": "tok-1", "token_type": "Bearer", "expires_in": 3600})))
    }
    fn authorised(h: &HeaderMap) -> bool {
        h.get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer tok-1")
    }
    async fn submit(State(calls): State<Calls>, headers: HeaderMap, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
        if !authorised(&headers) {
            return (StatusCode::UNAUTHORIZED, Json(json!({})));
        }
        {
            let mut throttle = THROTTLE.lock().unwrap();
            if *throttle > 0 {
                *throttle -= 1;
                return (StatusCode::TOO_MANY_REQUESTS, Json(json!({"error": {"code": "TooManyRequests", "message": "Too many requests"}})));
            }
        }
        let n = {
            let mut c = calls.lock().unwrap();
            c.push(("submit".into(), body.clone()));
            c.iter().filter(|(k, _)| k == "submit").count()
        };
        let code = body["documents"][0]["codeNumber"].clone();
        answered((
            StatusCode::ACCEPTED,
            Json(
                json!({"submissionUid": format!("SUB-{n}"), "acceptedDocuments": [{"uuid": format!("UUID-{n}"), "invoiceCodeNumber": code}], "rejectedDocuments": []}),
            ),
        ))
        .await
    }
    async fn status(headers: HeaderMap, Path(uid): Path<String>) -> (StatusCode, Json<Value>) {
        if !authorised(&headers) {
            return (StatusCode::UNAUTHORIZED, Json(json!({})));
        }
        let n = uid.trim_start_matches("SUB-");
        (
            StatusCode::OK,
            Json(json!({"overallStatus": "valid", "documentSummary": [{"uuid": format!("UUID-{n}"), "status": "Valid", "longId": format!("LONG-{n}"),
                                                                                  "dateTimeValidated": chrono::Utc::now().to_rfc3339()}]})),
        )
    }
    async fn cancel(State(calls): State<Calls>, headers: HeaderMap, Path(uuid): Path<String>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
        if !authorised(&headers) {
            return (StatusCode::UNAUTHORIZED, Json(json!({})));
        }
        calls.lock().unwrap().push(("cancel".into(), json!({"uuid": uuid, "body": body})));
        answered((StatusCode::OK, Json(json!({"uuid": uuid, "status": "Cancelled"})))).await
    }
    async fn details(State(calls): State<Calls>, headers: HeaderMap, Path(uuid): Path<String>) -> (StatusCode, Json<Value>) {
        if !authorised(&headers) {
            return (StatusCode::UNAUTHORIZED, Json(json!({})));
        }
        let cancelled = calls.lock().unwrap().iter().any(|(k, v)| k == "cancel" && v["uuid"] == json!(uuid));
        (StatusCode::OK, Json(json!({"uuid": uuid, "status": if cancelled { "Cancelled" } else { "Valid" }})))
    }
    let app = Router::new()
        .route("/connect/token", post(token))
        .route("/api/v1.0/documentsubmissions/", post(submit))
        .route("/api/v1.0/documentsubmissions/{uid}", get(status))
        .route("/api/v1.0/documents/state/{uuid}/state", put(cancel))
        .route("/api/v1.0/documents/{uuid}/details", get(details))
        .with_state(calls);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

/// Malaysia's e-invoices through MyInvois: submitted, validated, their link recorded, cancelled.
async fn myinvois(k: &Arc<Kernel>, calls: &Calls, lhdn: &str) {
    let tenant = k
        .create_tenant(NewTenant {
            slug: "myinvois".into(),
            name: "MyInvois".into(),
            admin_email: "admin@myinvois.test".into(),
            admin_password: "Correct-Horse-9".into(),
            admin_name: None,
            packages: ["core", "accounting", "inventory", "selling", "buying", "my"].iter().map(|s| s.to_string()).collect(),
            settings: Some(json!({"fiscal_year_start_month": 1})),
        })
        .await
        .expect("tenant");
    let session = k.login("myinvois", "admin@myinvois.test", "Correct-Horse-9").await.expect("login");
    let ctx: Ctx = k.load_ctx(tenant, session.user, Some(session.token_version), "it".into()).await.expect("ctx");
    let list = async |entity: &str, filters: Value| -> Vec<Doc> {
        let q = ListQuery { filters: ferrum_kernel::query::parse_filters(&filters).unwrap(), ..Default::default() };
        k.list(&ctx, entity, &q).await.unwrap().rows
    };
    let insert = async |entity: &str, v: Value| -> Doc { k.insert(&ctx, entity, obj(v)).await.unwrap_or_else(|e| panic!("insert {entity}: {e:?}")) };
    let myr = match list("Currency", json!({"code": "MYR"})).await.into_iter().next() {
        Some(c) => c,
        None => insert("Currency", json!({"code": "MYR", "currency_name": "Ringgit", "symbol": "RM", "precision": 2})).await,
    };
    let co = insert(
        "Company",
        json!({"company_name": "Selangor Supplies Sdn Bhd", "abbr": "SS", "default_currency": myr["id"], "country": "Malaysia", "my_sst_number": "W10-1808-32000001",
               "my_tin": "C21638015020", "my_brn": "201901012345", "my_msic_code": "46510", "my_msic_name": "Wholesale of computer hardware, software and peripherals",
               "my_phone": "+60312345678", "my_street": "Lot 66, Persiaran Jaya", "my_city": "Shah Alam", "my_postal_code": "40000", "my_state": "Selangor",
               "my_myinvois_mode": "Sandbox", "my_client_id": "ferrum-client", "my_client_secret": "s3cret"}),
    )
    .await;
    let cid = uid(&co);
    let nos = list("Uom", json!({"uom_name": "Nos"})).await.remove(0);
    let group = list("ItemGroup", json!({"group_name": "Products"})).await.remove(0);
    let goods = uid(&insert(
        "Item",
        json!({"item_code": "LAPTOP", "item_name": "Laptop", "item_group": group["id"], "stock_uom": nos["id"], "is_stock_item": false,
                                         "standard_rate": "100", "my_sst_category": "Sales Tax 10%", "my_kind": "Goods"}),
    )
    .await);
    let customer = async |name: &str, more: Value| -> Uuid {
        let mut v = obj(json!({"customer_name": name}));
        v.extend(more.as_object().cloned().unwrap_or_default());
        let c = uid(&insert("Customer", Value::Object(v)).await);
        insert(
            "Address",
            json!({"address_type": "Billing", "address_line1": "1 Jalan Ampang", "city": "Kuala Lumpur", "state": "Kuala Lumpur", "postal_code": "50450",
                                 "country": "Malaysia", "is_primary": true, "customer": c.to_string()}),
        )
        .await;
        c
    };
    let buyer = customer("Ampang Trading Sdn Bhd", json!({"my_tin": "C20830570210", "my_brn": "200501023456", "my_phone": "+60321234567"})).await;
    let si =
        insert("SalesInvoice", json!({"company": cid.to_string(), "customer": buyer.to_string(), "items": [{"item": goods.to_string(), "qty": "2"}]})).await;
    assert_eq!(dec(&si["total_taxes"]), Decimal::from(20));
    let si = k.submit(&ctx, "SalesInvoice", uid(&si), None).await.expect("submit");
    assert_eq!(si["my_einvoice_status"], json!("Pending"));
    while k.dispatch_outbox_once().await.expect("outbox") > 0 {}
    let done = k.get(&ctx, "SalesInvoice", uid(&si), false).await.unwrap();
    assert_eq!(
        (done["my_einvoice_status"].clone(), done["my_uuid"].clone(), done["my_validation_url"].clone()),
        (json!("Valid"), json!("UUID-1"), json!(format!("{lhdn}/UUID-1/share/LONG-1")))
    );
    let sent = calls.lock().unwrap().iter().find(|(k, _)| k == "submit").cloned().expect("submitted").1;
    let d = &sent["documents"][0];
    let bytes = base64::engine::general_purpose::STANDARD.decode(d["document"].as_str().unwrap()).unwrap();
    use sha2::Digest;
    assert_eq!(d["documentHash"].as_str().unwrap(), hex::encode(sha2::Sha256::digest(&bytes)));
    let document: Value = serde_json::from_slice(&bytes).unwrap();
    let inv = &document["Invoice"][0];
    assert_eq!(inv["InvoiceTypeCode"][0], json!({"_": "01", "listVersionID": "1.0"}));
    let supplier = &inv["AccountingSupplierParty"][0]["Party"][0];
    assert_eq!(supplier["PartyIdentification"][0]["ID"][0], json!({"_": "C21638015020", "schemeID": "TIN"}));
    assert_eq!(supplier["IndustryClassificationCode"][0]["_"], json!("46510"));
    assert_eq!(supplier["PostalAddress"][0]["CountrySubentityCode"][0]["_"], json!("10"), "Selangor");
    let buyer_party = &inv["AccountingCustomerParty"][0]["Party"][0];
    assert_eq!(buyer_party["PostalAddress"][0]["CountrySubentityCode"][0]["_"], json!("14"), "Kuala Lumpur");
    assert_eq!(inv["TaxTotal"][0]["TaxSubtotal"][0]["TaxCategory"][0]["ID"][0]["_"], json!("01"), "sales tax");
    assert_eq!(inv["TaxTotal"][0]["TaxAmount"][0]["_"], json!(20.0));
    assert_eq!(inv["InvoiceLine"][0]["Item"][0]["CommodityClassification"][0]["ItemClassificationCode"][0], json!({"_": "022", "listID": "CLASS"}));

    // Within 72 hours of validation, a cancellation cancels it at LHDN.
    k.cancel(&ctx, "SalesInvoice", uid(&si), None).await.expect("cancel");
    while k.dispatch_outbox_once().await.expect("outbox") > 0 {}
    assert_eq!(k.get(&ctx, "SalesInvoice", uid(&si), false).await.unwrap()["my_einvoice_status"], json!("Cancelled"));
    let cancelled = calls.lock().unwrap().iter().find(|(k, _)| k == "cancel").cloned().expect("cancelled").1;
    assert_eq!((cancelled["uuid"].clone(), cancelled["body"]["status"].clone()), (json!("UUID-1"), json!("cancelled")));

    // A consumer buys under the general public's TIN.
    let person = customer("Ali bin Abu", json!({})).await;
    let si =
        insert("SalesInvoice", json!({"company": cid.to_string(), "customer": person.to_string(), "items": [{"item": goods.to_string(), "qty": "1"}]})).await;
    k.submit(&ctx, "SalesInvoice", uid(&si), None).await.expect("submit");
    while k.dispatch_outbox_once().await.expect("outbox") > 0 {}
    let sent = calls.lock().unwrap().iter().filter(|(k, _)| k == "submit").nth(1).cloned().expect("second").1;
    let bytes = base64::engine::general_purpose::STANDARD.decode(sent["documents"][0]["document"].as_str().unwrap()).unwrap();
    let document: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(document["Invoice"][0]["AccountingCustomerParty"][0]["Party"][0]["PartyIdentification"][0]["ID"][0]["_"], json!("EI00000000010"));

    // ───────────── a request delivered again: LHDN is asked once ─────────────
    // An event as the outbox holds it; `take` marks it handled, as a replica's dispatcher takes it.
    let event = async |topic: &str, invoice: Uuid, take: bool| {
        let mut tx = k.db.system_tx().await.unwrap();
        let sql = if take {
            "update outbox set processed_at = now() where topic = $1 and record_id = $2 and processed_at is null returning id, tenant_id, payload"
        } else {
            "select id, tenant_id, payload from outbox where topic = $1 and record_id = $2"
        };
        let (id, tenant_id, payload): (i64, Uuid, Value) = sqlx::query_as(sql).bind(topic).bind(invoice).fetch_one(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        ferrum_kernel::outbox::Event { id, tenant_id, topic: topic.into(), record_id: Some(invoice), payload, ..Default::default() }
    };
    let dies = async |ev: ferrum_kernel::outbox::Event| {
        let gone = Arc::new(tokio::sync::Notify::new());
        *HANG.lock().unwrap() = Some(gone.clone());
        tokio::select! {
            r = ferrum_countries::myinvois::MyInvois.on_event(k, &ev) => panic!("LHDN never answers this one: {r:?}"),
            () = gone.notified() => {}
        }
        ferrum_countries::myinvois::MyInvois.on_event(k, &ev).await.expect("the next replica");
    };
    let count = |what: &str| calls.lock().unwrap().iter().filter(|(k, _)| k == what).count();
    let new_invoice = async || {
        let si = insert("SalesInvoice", json!({"company": cid.to_string(), "customer": buyer.to_string(), "items": [{"item": goods.to_string(), "qty": "1"}]}))
            .await;
        uid(&k.submit(&ctx, "SalesInvoice", uid(&si), None).await.expect("submit"))
    };
    let state = async |inv: Uuid| {
        let d = k.get(&ctx, "SalesInvoice", inv, false).await.unwrap();
        (d["my_einvoice_status"].clone(), d["my_einvoice_error"].as_str().unwrap_or_default().to_string())
    };
    // Validated, then its submission again; cancelled, then its cancellation again.
    let twice = new_invoice().await;
    while k.dispatch_outbox_once().await.expect("outbox") > 0 {}
    let (submits, cancels) = (count("submit"), count("cancel"));
    ferrum_countries::myinvois::MyInvois.on_event(k, &event(ferrum_countries::myinvois::SUBMIT_TOPIC, twice, false).await).await.expect("again");
    assert_eq!((count("submit") - submits, state(twice).await.0), (0, json!("Valid")));
    while k.dispatch_outbox_once().await.expect("outbox") > 0 {}
    k.cancel(&ctx, "SalesInvoice", twice, None).await.expect("cancel");
    while k.dispatch_outbox_once().await.expect("outbox") > 0 {}
    ferrum_countries::myinvois::MyInvois.on_event(k, &event(ferrum_countries::myinvois::CANCEL_TOPIC, twice, false).await).await.expect("again");
    assert_eq!((count("cancel") - cancels, state(twice).await.0), (1, json!("Cancelled")));
    // LHDN takes the submission and the replica sending it dies before it hears back: not sent again, left to a person.
    let died = new_invoice().await;
    let submits = count("submit");
    dies(event(ferrum_countries::myinvois::SUBMIT_TOPIC, died, true).await).await;
    let (status, error) = state(died).await;
    assert_eq!((count("submit") - submits, status), (1, json!("Pending")), "{error}");
    assert!(error.contains("may have reached MyInvois"), "{error}");
    // LHDN cancels one and the replica asking dies first: the next asks LHDN, and records it.
    let validated = new_invoice().await;
    while k.dispatch_outbox_once().await.expect("outbox") > 0 {}
    k.cancel(&ctx, "SalesInvoice", validated, None).await.expect("cancel");
    let cancels = count("cancel");
    dies(event(ferrum_countries::myinvois::CANCEL_TOPIC, validated, true).await).await;
    assert_eq!((count("cancel") - cancels, state(validated).await.0), (1, json!("Cancelled")));

    // ───────────── a person resolves a submission that may have reached MyInvois ─────────────
    let act = async |inv: Uuid, action: &str, params: Value| k.run_action(&ctx, "SalesInvoice", inv, action, params).await;
    let answer = json!({"uuid": "UUID-HAND", "status": "Valid", "long_id": "LONG-HAND"});
    // Neither is open to an invoice not waiting for MyInvois's answer.
    for (inv, action) in [(validated, "my_record_myinvois"), (validated, "my_submit_again"), (twice, "my_record_myinvois")] {
        let refused = act(inv, action, answer.clone()).await;
        assert!(refused.as_ref().is_err_and(|e| e.to_string().contains("not available")), "{action}: {refused:?}");
    }
    // The portal has it: recorded as LHDN validated it, and nothing is submitted.
    let submits = count("submit");
    assert_eq!(act(died, "my_record_myinvois", answer.clone()).await.expect("recorded")["status"], json!("Valid"));
    while k.dispatch_outbox_once().await.expect("outbox") > 0 {}
    let d = k.get(&ctx, "SalesInvoice", died, false).await.unwrap();
    assert_eq!(
        (count("submit") - submits, d["my_einvoice_status"].clone(), d["my_validation_url"].clone(), d["my_einvoice_error"].clone()),
        (0, json!("Valid"), json!(format!("{lhdn}/UUID-HAND/share/LONG-HAND")), Value::Null)
    );
    assert!(act(died, "my_record_myinvois", answer.clone()).await.is_err(), "recorded once");
    // The portal does not have it: submitted again, once, as a new request, and validated.
    let lost = new_invoice().await;
    dies(event(ferrum_countries::myinvois::SUBMIT_TOPIC, lost, true).await).await;
    assert_eq!(state(lost).await.0, json!("Pending"));
    let submits = count("submit");
    act(lost, "my_submit_again", Value::Null).await.expect("submitted again");
    while k.dispatch_outbox_once().await.expect("outbox") > 0 {}
    assert_eq!((count("submit") - submits, state(lost).await), (1, (json!("Valid"), String::new())));
    assert!(act(lost, "my_submit_again", Value::Null).await.is_err(), "once it is valid, not again");

    // ───────────── a failure that certainly took nothing is retried by itself ─────────────
    // LHDN's 429, then a connection never made: each submission is retried and validated, once, with no person.
    for refuse in ["throttled", "refused"] {
        let inv = new_invoice().await;
        let ev = event(ferrum_countries::myinvois::SUBMIT_TOPIC, inv, true).await;
        let submits = count("submit");
        if refuse == "throttled" {
            *THROTTLE.lock().unwrap() = 1;
        } else {
            let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
            // SAFETY: this test's own process; set back below.
            unsafe { std::env::set_var("FERRUM_MY_MYINVOIS_URL", format!("http://{closed}")) };
        }
        let first = ferrum_countries::myinvois::MyInvois.on_event(k, &ev).await;
        unsafe { std::env::set_var("FERRUM_MY_MYINVOIS_URL", lhdn) };
        assert!(first.is_err(), "{refuse}: tried again later");
        ferrum_countries::myinvois::MyInvois.on_event(k, &ev).await.expect("the retry");
        while k.dispatch_outbox_once().await.expect("outbox") > 0 {}
        assert_eq!((count("submit") - submits, state(inv).await), (1, (json!("Valid"), String::new())), "{refuse}");
    }
}

async fn run(k: &Arc<Kernel>, case: &Case) {
    let code = case.code;
    let tenant = k
        .create_tenant(NewTenant {
            slug: code.into(),
            name: case.country.into(),
            admin_email: format!("admin@{code}.test"),
            admin_password: "Correct-Horse-9".into(),
            admin_name: None,
            packages: ["core", "accounting", "inventory", "selling", "buying", code].iter().map(|s| s.to_string()).collect(),
            settings: Some(json!({"fiscal_year_start_month": 1})),
        })
        .await
        .unwrap_or_else(|e| panic!("{code}: tenant: {e:?}"));
    let session = k.login(code, &format!("admin@{code}.test"), "Correct-Horse-9").await.expect("login");
    let ctx: Ctx = k.load_ctx(tenant, session.user, Some(session.token_version), "it".into()).await.expect("ctx");
    let list = async |entity: &str, filters: Value| -> Vec<Doc> {
        let q = ListQuery { filters: ferrum_kernel::query::parse_filters(&filters).unwrap(), ..Default::default() };
        k.list(&ctx, entity, &q).await.unwrap().rows
    };
    let insert = async |entity: &str, v: Value| -> Doc { k.insert(&ctx, entity, obj(v)).await.unwrap_or_else(|e| panic!("{code}: insert {entity}: {e:?}")) };
    let currency = match list("Currency", json!({"code": case.currency})).await.into_iter().next() {
        Some(c) => c,
        None => insert("Currency", json!({"code": case.currency, "currency_name": case.currency, "symbol": case.currency, "precision": 2})).await,
    };
    let (_, country) = ferrum_countries::all().into_iter().find(|(c, _)| *c == code).unwrap();
    let mut company = obj(
        json!({"company_name": format!("{} Trading", case.country), "abbr": code.to_uppercase(), "default_currency": currency["id"], "country": case.country}),
    );
    company.insert(country.number_field.into(), json!(case.number));
    company.extend(case.company.as_object().cloned().unwrap_or_default());
    let co = insert("Company", Value::Object(company)).await;
    let cid = uid(&co);
    assert!(co[country.number_field].as_str().is_some_and(|n| !n.is_empty()), "{code}: the number is kept");
    let mut patch = Doc::new();
    patch.insert(country.number_field.into(), json!("X1"));
    let bad = k.update(&ctx, "Company", cid, patch, None).await;
    assert!(bad.is_err(), "{code}: a number that is not one is refused");

    let nos = list("Uom", json!({"uom_name": "Nos"})).await.remove(0);
    let group = list("ItemGroup", json!({"group_name": "Products"})).await.remove(0);
    let item = async |name: &str, kind: &str, category: Option<&str>| -> Uuid {
        let mut v = obj(
            json!({"item_code": name, "item_name": name, "item_group": group["id"], "stock_uom": nos["id"], "is_stock_item": false, "standard_rate": "100"}),
        );
        v.insert(country.kind_field.into(), json!(kind));
        if let Some(c) = category {
            v.insert(country.category_field.into(), json!(c));
        }
        uid(&insert("Item", Value::Object(v)).await)
    };
    let goods = item("GOODS", "Goods", case.goods).await;
    let services = item("CONSULTING", "Services", case.services).await;
    let party = async |entity: &str, name: &str, country: &str| -> Uuid {
        let mut v = Doc::new();
        v.insert(if entity == "Customer" { "customer_name" } else { "supplier_name" }.into(), json!(name));
        let p = uid(&insert(entity, Value::Object(v)).await);
        let mut a = obj(json!({"address_type": "Billing", "address_line1": "1 Main Road", "city": "City", "country": country, "is_primary": true}));
        a.insert(entity.to_lowercase(), json!(p.to_string()));
        insert("Address", Value::Object(a)).await;
        p
    };
    let home = party("Customer", "Local Buyer", case.country).await;
    if let Some(more) = case.buyer.as_object().filter(|m| !m.is_empty()) {
        k.update(&ctx, "Customer", home, more.clone(), None).await.unwrap_or_else(|e| panic!("{code}: customer: {e:?}"));
    }
    let abroad = party("Customer", "Overseas Buyer", "United States").await;
    let sale = async |customer: Uuid| -> Doc {
        insert("SalesInvoice", json!({"company": cid.to_string(), "customer": customer.to_string(), "items": [{"item": goods.to_string(), "qty": "1"}]})).await
    };
    let si = sale(home).await;
    assert_eq!(dec(&si["total_taxes"]), Decimal::from(case.t), "{code}: the sale at home");
    let si = k.submit(&ctx, "SalesInvoice", uid(&si), None).await.unwrap_or_else(|e| panic!("{code}: submit: {e:?}"));
    if let Some(expect) = case.pint {
        let sent = k.get(&ctx, "SalesInvoice", uid(&si), false).await.unwrap();
        assert_eq!(sent[&format!("{code}_peppol_status")], json!("Pending"), "{code}: sent through Peppol on submit");
        let x = k.run_action(&ctx, "SalesInvoice", uid(&si), &format!("{code}_pint"), json!({})).await.unwrap_or_else(|e| panic!("{code}: PINT: {e:?}"));
        let xml = x["file"]["content"].as_str().unwrap();
        for part in expect {
            assert!(xml.contains(part), "{code}: {part} in {xml}");
        }
    }
    let export = sale(abroad).await;
    assert_eq!((dec(&export["total_taxes"]), export["tax_breakdown"][0]["category"].clone()), (Decimal::ZERO, json!("Export")), "{code}: the export");
    k.submit(&ctx, "SalesInvoice", uid(&export), None).await.unwrap_or_else(|e| panic!("{code}: submit export: {e:?}"));

    let supplier = party("Supplier", "Local Supplier", case.country).await;
    let pi = insert(
        "PurchaseInvoice",
        json!({"company": cid.to_string(), "supplier": supplier.to_string(), "bill_no": "L-1", "items": [{"item": goods.to_string(), "qty": "1", "price_list_rate": "100"}]}),
    )
    .await;
    assert_eq!(dec(&pi["total_taxes"]), Decimal::from(case.i), "{code}: the purchase at home");
    k.submit(&ctx, "PurchaseInvoice", uid(&pi), None).await.unwrap_or_else(|e| panic!("{code}: submit purchase: {e:?}"));
    let foreign = party("Supplier", "Overseas Adviser", "United States").await;
    let rc = insert(
        "PurchaseInvoice",
        json!({"company": cid.to_string(), "supplier": foreign.to_string(), "bill_no": "F-1", "items": [{"item": services.to_string(), "qty": "1", "price_list_rate": "100"}]}),
    )
    .await;
    let row = rc["taxes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["reverse_charge"] == json!(true))
        .cloned()
        .unwrap_or_else(|| panic!("{code}: no reverse charge: {:?}", rc["taxes"]));
    assert_eq!(
        (dec(&row["tax_amount"]), dec(&rc["grand_total"])),
        (Decimal::from(case.r), Decimal::from(100)),
        "{code}: services from abroad, reverse-charged"
    );
    k.submit(&ctx, "PurchaseInvoice", uid(&rc), None).await.unwrap_or_else(|e| panic!("{code}: submit reverse charge: {e:?}"));

    if code == "mx" {
        // IVA is owed when collected: the local sale is paid.
        let bank = list("Account", json!({"company": cid.to_string(), "account_number": "1121"})).await.remove(0);
        let pay = insert(
            "PaymentEntry",
            json!({"company": cid.to_string(), "payment_type": "Receive", "customer": home.to_string(), "bank_account": bank["id"], "currency": currency["id"],
                   "paid_amount": si["grand_total"], "references": [{"invoice_type": "Sales Invoice", "invoice": si["id"], "allocated_amount": si["grand_total"]}]}),
        )
        .await;
        k.submit(&ctx, "PaymentEntry", uid(&pay), None).await.expect("payment");
    }

    let got = returned(k, &ctx, case, cid).await;
    for (b, want) in case.boxes {
        assert_eq!(got.get(*b).copied(), Some(Decimal::from(*want)), "{code}: box {b} of {got:?}");
    }
    if case.definition {
        // A credit note and what gives every box a figure.
        let mut made: HashMap<String, Uuid> = HashMap::new();
        let credit = insert(
            "SalesInvoice",
            json!({"company": cid.to_string(), "customer": home.to_string(), "is_return": true, "return_against": si["id"], "items": [{"item": goods.to_string(), "qty": "-1"}]}),
        )
        .await;
        k.submit(&ctx, "SalesInvoice", uid(&credit), None).await.unwrap_or_else(|e| panic!("{code}: credit note: {e:?}"));
        for (n, (doc, far, lines)) in extras(code).into_iter().enumerate() {
            let mut rows = Vec::new();
            for (kind, category) in lines {
                let key = format!("{kind}-{}", category.unwrap_or("none"));
                let id = match made.get(&key) {
                    Some(i) => *i,
                    None => {
                        let i = item(&key, kind, *category).await;
                        made.insert(key.clone(), i);
                        i
                    }
                };
                rows.push(json!({"item": id.to_string(), "qty": "1", "price_list_rate": "100"}));
            }
            let v = if doc == "SalesInvoice" {
                json!({"company": cid.to_string(), "customer": (if far { abroad } else { home }).to_string(), "items": rows})
            } else {
                json!({"company": cid.to_string(), "supplier": (if far { foreign } else { supplier }).to_string(), "bill_no": format!("X-{n}"), "items": rows})
            };
            let d = insert(doc, v).await;
            k.submit(&ctx, doc, uid(&d), None).await.unwrap_or_else(|e| panic!("{code}: extra {n}: {e:?}"));
        }
        check(code, &returned(k, &ctx, case, cid).await, full(code));
        if code == "cn" {
            // A small-scale taxpayer: its taxable sales on the simplified method.
            let mut small = obj(
                json!({"company_name": "China Small Trading", "abbr": "CNS", "default_currency": currency["id"], "country": case.country, "cn_small_scale": true}),
            );
            small.insert(country.number_field.into(), json!(case.number));
            let small = uid(&insert("Company", Value::Object(small)).await);
            let s =
                insert("SalesInvoice", json!({"company": small.to_string(), "customer": home.to_string(), "items": [{"item": goods.to_string(), "qty": "1"}]}))
                    .await;
            k.submit(&ctx, "SalesInvoice", uid(&s), None).await.expect("small-scale sale");
            let small = returned(k, &ctx, case, small).await;
            check("cn small-scale", &small, &[("S", "100"), ("OUT", "1"), ("IN", "0"), ("DUE", "1"), ("13", "0"), ("EXP", "0")]);
        }
        if code == "sg" {
            // An early-payment discount that takes tax back (0.90 of a 10.90 discount on 109) takes its base and
            // tax off the standard-rated supplies on the payment's day: the return says what the books say.
            let paid = sale(home).await;
            let paid = k.submit(&ctx, "SalesInvoice", uid(&paid), None).await.unwrap();
            let account = async |number: &str| list("Account", json!({"company": cid.to_string(), "account_number": number})).await.remove(0)["id"].clone();
            let allowed = list("Account", json!({"company": cid.to_string(), "account_name": "Sales"})).await.remove(0);
            let pay = insert(
                "PaymentEntry",
                json!({"company": cid.to_string(), "payment_type": "Receive", "customer": home.to_string(), "bank_account": account("1121").await, "paid_amount": "98.10",
                       "references": [{"invoice": paid["id"], "allocated_amount": "98.10", "discount_amount": "10.90", "discount_account": allowed["id"], "discount_reduces_tax": true}]}),
            )
            .await;
            k.submit(&ctx, "PaymentEntry", uid(&pay), None).await.expect("payment");
            let got = returned(k, &ctx, case, cid).await;
            check(
                "sg after a discount",
                &got,
                &[
                    ("1", "390"),
                    ("2", "200"),
                    ("3", "100"),
                    ("4", "690"),
                    ("5", "300"),
                    ("6", "35.1"),
                    ("7", "18"),
                    ("8", "17.1"),
                    ("13", "690"),
                    ("14", "100"),
                ],
            );
            let output_tax = account("2131").await.as_str().unwrap().to_string();
            let mut tx = k.db.tenant_tx(ctx.tenant).await.unwrap();
            let output: Option<Decimal> = sqlx::query_scalar("select sum(credit - debit) from journal_line where company_id = $1 and account_id = $2::uuid")
                .bind(cid)
                .bind(output_tax)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            assert_eq!(output, Some(got["SR_TAX"]), "sg: the output tax the return counts is the output tax account's");
        }
    }
    if code == "th" || code == "kr" {
        // a_template_company_is_still_taxed: a company made from a national chart books VAT on the accounts standing
        // for output and input tax (erp-4).
        let template = chart::national_template(k, &ctx, &cid.to_string(), &format!("{} National", case.country), &["5292"]).await;
        let mut national = obj(
            json!({"company_name": format!("{} National", case.country), "abbr": format!("{}N", code.to_uppercase()), "default_currency": currency["id"], "country": case.country,
                                      "chart_template": template}),
        );
        national.insert(country.number_field.into(), json!(case.number));
        let nid = uid(&insert("Company", Value::Object(national)).await).to_string();
        let si = insert("SalesInvoice", json!({"company": nid, "customer": home.to_string(), "items": [{"item": goods.to_string(), "qty": "1"}]})).await;
        k.submit(&ctx, "SalesInvoice", uid(&si), None).await.expect("the template company's sale");
        let output = chart::account(k, &ctx, &nid, "2131").await;
        let lines = chart::posted(k, &ctx, si["id"].as_str().unwrap()).await;
        assert!(lines.contains(&(output.clone(), -Decimal::from(case.t))), "{code}: VAT on the account standing for 2131 ({output}): {lines:?}");
        let pi = insert(
            "PurchaseInvoice",
            json!({"company": nid, "supplier": supplier.to_string(), "bill_no": "N-1", "items": [{"item": goods.to_string(), "qty": "1", "price_list_rate": "100"}]}),
        )
        .await;
        k.submit(&ctx, "PurchaseInvoice", uid(&pi), None).await.expect("the template company's purchase");
        let input = chart::account(k, &ctx, &nid, "1151").await;
        let lines = chart::posted(k, &ctx, pi["id"].as_str().unwrap()).await;
        assert!(lines.contains(&(input.clone(), Decimal::from(case.i))), "{code}: input VAT on the account standing for 1151 ({input}): {lines:?}");
    }
    if code == "sg" {
        // A rate kept as data wins over the built-in 9%, and stops when it ends.
        let r = insert("TaxRate", json!({"country": "SG", "category": "Standard", "rate": "10", "valid_from": "2026-01-01"})).await;
        assert_eq!(dec(&sale(home).await["total_taxes"]), Decimal::from(10), "sg: the Tax Rate record's 10%");
        k.update(&ctx, "TaxRate", uid(&r), obj(json!({"valid_to": "2026-01-31"})), None).await.expect("end the rate");
        assert_eq!(dec(&sale(home).await["total_taxes"]), Decimal::from(9), "sg: back to the built-in 9%");
        assert!(
            k.insert(&ctx, "TaxRate", obj(json!({"country": "sg", "category": "Standard", "rate": "5", "valid_from": "2026-02-01"}))).await.is_err(),
            "a code in capitals"
        );
    }
}
