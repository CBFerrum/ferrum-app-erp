//! Countries whose VAT or GST works the common way, each its own app on ERP's localization seam
//! (Ferrum docs/plan/localization.md, L6 and L7), sharing one engine ([`engine`]): South East Asia
//! (Singapore, Malaysia, Indonesia, Thailand, the Philippines, Vietnam), the Gulf (Saudi Arabia,
//! the United Arab Emirates), Australia, New Zealand, Japan, Mexico and China.
//!
//! Each module is an app as Ferrum compiles them in (`MANIFEST`, `packages`, `register`,
//! `reports`, `maintenance`): its manifest is `apps/<code>.yaml` and its package `packages/<code>`.

pub mod engine;
mod keys;
pub mod pint;

pub mod ae;
pub mod au;
pub mod cn;
pub mod id;
pub mod jp;
pub mod mx;
pub mod my;
pub mod myinvois;
pub mod nz;
pub mod ph;
pub mod sa;
pub mod sg;
pub mod th;
pub mod vn;

pub(crate) use ferrum_domain::util;

include!(concat!(env!("OUT_DIR"), "/packages.rs"));
// The countries described as data (`data/<code>.json`): a module each, written by build.rs.
include!(concat!(env!("OUT_DIR"), "/data_apps.rs"));

/// One country's package.
pub(crate) fn packages_of(name: &str) -> std::result::Result<Vec<ferrum_meta::Package>, ferrum_meta::MetaError> {
    let mine: Vec<(&str, &str, &str)> = EMBEDDED.iter().filter(|(p, _, _)| *p == name).copied().collect();
    ferrum_meta::catalog::load_embedded(&mine)
}

/// A country's app around its `COUNTRY` and its `reports_list()`: its manifest and package, its
/// rules on ERP's seam, its registration numbers' check, its returns, and, with its PINT
/// specialization, its Peppol e-invoices.
macro_rules! app {
    ($code:literal) => {
        crate::app!(@base $code, |_h: &mut ferrum_kernel::HookRegistry| {});
    };
    ($code:literal, hooks = $f:path) => {
        crate::app!(@base $code, |h: &mut ferrum_kernel::HookRegistry| $f(h));
    };
    ($code:literal, $pint:expr) => {
        crate::app!(@base $code, |h: &mut ferrum_kernel::HookRegistry| {
            h.register("SalesInvoice", std::sync::Arc::new(crate::pint::PintHook(&COUNTRY, &$pint)));
        });
    };
    (@base $code:literal, $extra:expr) => {
        /// The app's `app.yaml`.
        pub const MANIFEST: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/apps/", $code, ".yaml"));
        /// The app's package.
        pub const PACKAGE: &str = $code;
        /// Further manifests the server lists beside this app's (none).
        pub const EXTRA_MANIFESTS: &[(&str, &str)] = &[];

        pub fn packages() -> std::result::Result<Vec<ferrum_meta::Package>, ferrum_meta::MetaError> {
            crate::packages_of(PACKAGE)
        }

        pub fn register(h: &mut ferrum_kernel::HookRegistry) {
            ferrum_app_erp::localization::add(std::sync::Arc::new(crate::engine::National(&COUNTRY)));
            h.scoped(&[PACKAGE.to_string()], |h| {
                for entity in ["Company", "Customer", "Supplier"] {
                    h.register(entity, std::sync::Arc::new(crate::engine::NumberHook(&COUNTRY)));
                }
                ($extra)(h);
            });
        }

        pub fn reports() -> Vec<std::sync::Arc<dyn ferrum_domain::reports::ReportSource>> {
            reports_list()
        }

        pub async fn maintenance(_k: &ferrum_kernel::Kernel, _tenant: uuid::Uuid) -> ferrum_kernel::Result<()> {
            Ok(())
        }
    };
}
pub(crate) use app;

/// The countries of this crate the server does not name one by one (erp-6, erp-7, erp-8, kept as data): their
/// manifests, for the server's `manifests` item (each listed with the empty name: an app of its own).
pub const EXTRA_MANIFESTS: &[(&str, &str)] = &[
    ("", r#ar::MANIFEST),
    ("", r#ch::MANIFEST),
    ("", r#cl::MANIFEST),
    ("", r#co::MANIFEST),
    ("", r#eg::MANIFEST),
    ("", r#il::MANIFEST),
    ("", r#ke::MANIFEST),
    ("", r#kr::MANIFEST),
    ("", r#ng::MANIFEST),
    ("", r#pe::MANIFEST),
    ("", r#tr::MANIFEST),
    ("", r#za::MANIFEST),
];

/// The countries' rules and returns, for tests and tools.
pub fn all() -> Vec<(&'static str, &'static engine::Country)> {
    let mut all = vec![
        ("ae", &ae::COUNTRY),
        ("au", &au::COUNTRY),
        ("cn", &cn::COUNTRY),
        ("id", &id::COUNTRY),
        ("jp", &jp::COUNTRY),
        ("mx", &mx::COUNTRY),
        ("my", &my::COUNTRY),
        ("nz", &nz::COUNTRY),
        ("ph", &ph::COUNTRY),
        ("sa", &sa::COUNTRY),
        ("sg", &sg::COUNTRY),
        ("th", &th::COUNTRY),
        ("vn", &vn::COUNTRY),
    ];
    all.extend(data_countries());
    all
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_data_country_loads() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for (code, country) in super::data_countries() {
            assert_eq!(country.package, code);
            assert!(dir.join(format!("apps/{code}.yaml")).is_file(), "{code}: its manifest");
            assert!(dir.join(format!("packages/{code}/package.yaml")).is_file(), "{code}: its package");
        }
        let files = std::fs::read_dir(dir.join("data")).unwrap().count();
        assert_eq!(super::data_countries().len(), files, "every data file is a country");
    }

    #[test]
    fn korea_rates_and_numbers() {
        let kr = *super::r#kr::COUNTRY;
        assert_eq!(kr.rate("Standard", "2026-10-31").map(|(_, r)| r.to_string()).as_deref(), Some("10"));
        assert_eq!(kr.number.normal("123-45-67890").as_deref(), Some("1234567890"));
        assert_eq!(kr.number.normal("123-45-6789"), None);
    }

    /// The standard rate on a day, as text.
    fn rate(c: &super::engine::Country, category: &str, on: &str) -> Option<String> {
        c.rate(category, on).map(|(_, r)| r.normalize().to_string())
    }

    #[test]
    fn turkey_rates_and_numbers() {
        let tr = *super::r#tr::COUNTRY;
        assert_eq!((rate(tr, "Standard", "2023-07-09"), rate(tr, "Standard", "2023-07-10")), (Some("18".into()), Some("20".into())));
        assert_eq!((rate(tr, "Reduced", "2023-07-09"), rate(tr, "Reduced", "2023-07-10")), (Some("8".into()), Some("10".into())));
        assert_eq!(rate(tr, "Super Reduced", "2026-01-01"), Some("1".into()));
        assert_eq!(tr.number.normal("123 456 7890").as_deref(), Some("1234567890"));
        assert_eq!(tr.number.normal("12345678901").as_deref(), Some("12345678901"), "an identity number (TCKN)");
        assert_eq!(tr.number.normal("123456789"), None);
    }

    #[test]
    fn south_africa_rates_and_numbers() {
        let za = *super::r#za::COUNTRY;
        assert_eq!((rate(za, "Standard", "2018-03-31"), rate(za, "Standard", "2018-04-01")), (Some("14".into()), Some("15".into())));
        assert_eq!(za.number.normal("4123456789").as_deref(), Some("4123456789"));
        assert_eq!(za.number.normal("4 220 123 456").as_deref(), Some("4220123456"));
        assert_eq!(za.number.normal("5123456789"), None, "starts with 4");
    }

    #[test]
    fn switzerland_rates_and_numbers() {
        let ch = *super::r#ch::COUNTRY;
        assert_eq!((rate(ch, "Standard", "2023-12-31"), rate(ch, "Standard", "2024-01-01")), (Some("7.7".into()), Some("8.1".into())));
        assert_eq!((rate(ch, "Reduced", "2023-12-31"), rate(ch, "Reduced", "2024-01-01")), (Some("2.5".into()), Some("2.6".into())));
        assert_eq!((rate(ch, "Accommodation", "2023-12-31"), rate(ch, "Accommodation", "2024-01-01")), (Some("3.7".into()), Some("3.8".into())));
        // 1·5 + 2·4 + 3·3 + 4·2 + 5·7 + 6·6 + 7·5 + 8·4 = 168; 168 mod 11 = 3; 11 − 3 = 8.
        assert_eq!(ch.number.normal("CHE-123.456.788 MWST").as_deref(), Some("CHE123456788"));
        // 1·5 + 1·4 + 6·3 + 2·2 + 8·7 + 1·6 + 7·5 + 1·4 = 132; 132 mod 11 = 0; 11 − 0 = 11, written 0.
        assert_eq!(ch.number.normal("CHE-116.281.710").as_deref(), Some("CHE116281710"));
        assert_eq!(ch.number.normal("CHE-123.456.789"), None, "the wrong check digit");
    }

    #[test]
    fn israel_rates_and_numbers() {
        let il = *super::r#il::COUNTRY;
        assert_eq!((rate(il, "Standard", "2024-12-31"), rate(il, "Standard", "2025-01-01")), (Some("17".into()), Some("18".into())));
        // 1 4 3 8 5 12→3 7 16→7 = 1+4+3+8+5+3+7+7 = 38; 38 mod 10 = 8; 10 − 8 = 2.
        assert_eq!(il.number.normal("12-345678-2").as_deref(), Some("123456782"));
        assert_eq!(il.number.normal("512345679").as_deref(), Some("512345679"));
        assert_eq!(il.number.normal("123456789"), None);
    }

    #[test]
    fn egypt_rates_and_numbers() {
        let eg = *super::r#eg::COUNTRY;
        assert_eq!((rate(eg, "Standard", "2017-06-30"), rate(eg, "Standard", "2017-07-01")), (Some("13".into()), Some("14".into())));
        assert_eq!(eg.number.normal("123-456-789").as_deref(), Some("123456789"));
        assert_eq!(eg.number.normal("12345678"), None);
    }

    #[test]
    fn nigeria_rates_and_numbers() {
        let ng = *super::r#ng::COUNTRY;
        assert_eq!((rate(ng, "Standard", "2020-01-31"), rate(ng, "Standard", "2020-02-01")), (Some("5".into()), Some("7.5".into())));
        assert_eq!(ng.number.normal("12345678-0001").as_deref(), Some("123456780001"));
        assert_eq!(ng.number.normal("1234567890").as_deref(), Some("1234567890"));
        assert_eq!(ng.number.normal("12345"), None);
    }

    #[test]
    fn kenya_rates_and_numbers() {
        let ke = *super::r#ke::COUNTRY;
        assert_eq!(
            (rate(ke, "Standard", "2020-03-31"), rate(ke, "Standard", "2020-04-01"), rate(ke, "Standard", "2021-01-01")),
            (Some("16".into()), Some("14".into()), Some("16".into()))
        );
        assert_eq!(ke.number.normal("p051234567x").as_deref(), Some("P051234567X"));
        assert_eq!(ke.number.normal("P0512345678"), None);
    }

    #[test]
    fn chile_rates_and_numbers() {
        let cl = *super::r#cl::COUNTRY;
        assert_eq!(rate(cl, "Standard", "2026-01-01"), Some("19".into()));
        // From the right 8·2 + 7·3 + 6·4 + 5·5 + 4·6 + 3·7 + 2·2 + 1·3 = 138; 138 mod 11 = 6; 11 − 6 = 5.
        assert_eq!(cl.number.normal("12.345.678-5").as_deref(), Some("123456785"));
        assert_eq!(cl.number.normal("10.000.013-k").as_deref(), Some("10000013K"), "a check digit of K (11 − 1 = 10)");
        assert_eq!(cl.number.normal("10.000.004-0").as_deref(), Some("100000040"), "a check digit of 0 (11 − 0 = 11)");
        assert_eq!(cl.number.normal("12.345.678-9"), None);
    }

    #[test]
    fn colombia_rates_and_numbers() {
        let co = *super::r#co::COUNTRY;
        assert_eq!((rate(co, "Standard", "2016-12-31"), rate(co, "Standard", "2017-01-01")), (Some("16".into()), Some("19".into())));
        assert_eq!(rate(co, "Reduced", "2026-01-01"), Some("5".into()));
        assert_eq!(co.number.normal("900.123.456-8").as_deref(), Some("9001234568"), "nine digits and the check");
        assert_eq!(co.number.normal("80.012.345-9").as_deref(), Some("800123459"), "eight digits and the check");
        assert_eq!(co.number.normal("900.123.456-7"), None);
    }

    #[test]
    fn argentina_rates_and_numbers() {
        let ar = *super::r#ar::COUNTRY;
        assert_eq!(
            (rate(ar, "Standard", "2026-01-01"), rate(ar, "Reduced", "2026-01-01"), rate(ar, "Increased", "2026-01-01")),
            (Some("21".into()), Some("10.5".into()), Some("27".into()))
        );
        // 2·5 + 0·4 + 1·3 + 2·2 + 3·7 + 4·6 + 5·5 + 6·4 + 7·3 + 8·2 = 148; 148 mod 11 = 5; 11 − 5 = 6.
        assert_eq!(ar.number.normal("20-12345678-6").as_deref(), Some("20123456786"));
        assert_eq!(ar.number.normal("30-71234567-1").as_deref(), Some("30712345671"));
        assert_eq!(ar.number.normal("20-00000001-1"), None, "2·5 + 1·2 = 12, a remainder of 1, gives no digit");
    }

    #[test]
    fn peru_rates_and_numbers() {
        let pe = *super::r#pe::COUNTRY;
        assert_eq!(rate(pe, "Standard", "2026-01-01"), Some("18".into()));
        assert_eq!(pe.number.normal("20100123453").as_deref(), Some("20100123453"));
        assert_eq!(pe.number.normal("10123456781").as_deref(), Some("10123456781"));
        assert_eq!(pe.number.normal("20100123454"), None);
    }

    #[test]
    fn every_package_fits_erp_and_offers_its_categories() {
        for (code, country) in super::all() {
            let mine = super::packages_of(code).unwrap_or_else(|e| panic!("{code}: {e}"));
            assert_eq!(mine.len(), 1, "{code}");
            let mut all = ferrum_domain::packages().expect("the shared packages");
            all.extend(ferrum_app_erp::packages().expect("ERP's packages"));
            all.extend(mine);
            let catalog = ferrum_meta::Catalog::from_packages(all).unwrap_or_else(|e| panic!("{code}: {e}"));
            let schema = ferrum_meta::effective::build(&catalog, &[code.to_string()], &[], 1).unwrap_or_else(|e| panic!("{code}: {e}"));
            assert!(schema.warnings.is_empty(), "{code}: {:?}", schema.warnings);
            let item = schema.entity("Item").expect("Item");
            let field = item.field(country.category_field).unwrap_or_else(|| panic!("{code}: no {}", country.category_field));
            let options: Vec<String> = field.options.clone();
            assert_eq!(options, country.categories(), "{code}: the item's categories are the country's");
            assert!(options.iter().any(|o| o == country.default_category), "{code}: the default is offered");
            assert!(item.field(country.kind_field).is_some(), "{code}");
            for entity in ["Company", "Customer", "Supplier"] {
                assert!(schema.entity(entity).and_then(|e| e.field(country.number_field)).is_some(), "{code}: {entity}.{}", country.number_field);
            }
            if let super::engine::ReverseCharge::When(field) = country.reverse_charge {
                assert!(schema.entity("Company").and_then(|e| e.field(field)).is_some(), "{code}: Company.{field}");
            }
            if let Some((field, simple)) = country.simplified {
                assert!(schema.entity("Company").and_then(|e| e.field(field)).is_some(), "{code}: Company.{field}");
                assert!(country.rate(simple, "2026-10-31").is_some(), "{code}: {simple} has a rate");
            }
            assert!(country.rate(country.default_category, "2026-10-31").is_some() || country.default_category == super::engine::OUT_OF_SCOPE, "{code}");
        }
    }
}
