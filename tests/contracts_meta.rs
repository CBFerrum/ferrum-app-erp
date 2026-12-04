//! An action a person can press (not `hidden`) says what it promises: a contract with `effect`, `returns` and
//! `completion` (docs/guides/06 of the platform; `scripts/agent_parity.py` checks the same against its registry).
//! One test per package of ERP and its add-ons, so a new action without one fails the build of its own package.
//! This reads the packages' files and needs no database.

use ferrum_meta::types::{ActionDef, OverlayOp, Package};
use std::path::{Path, PathBuf};

fn package_dir(dir: &Path, name: &str) -> Option<PathBuf> {
    let read = std::fs::read_dir(dir).ok()?;
    for e in read.flatten() {
        let p = e.path();
        let n = e.file_name().to_string_lossy().to_string();
        if !p.is_dir() || matches!(n.as_str(), "target" | "node_modules" | "ui" | ".git" | "tests" | "src") {
            continue;
        }
        if p.join("package.yaml").is_file() {
            let text = std::fs::read_to_string(p.join("package.yaml")).unwrap_or_default();
            if text.lines().any(|l| l.trim_end() == format!("package: {name}")) {
                return Some(p);
            }
        } else if let Some(found) = package_dir(&p, name) {
            return Some(found);
        }
    }
    None
}

fn load(name: &str) -> Package {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = ["packages", "addons"].iter().find_map(|d| package_dir(&root.join(d), name)).unwrap_or_else(|| panic!("no package {name}"));
    ferrum_meta::catalog::load_package_dir(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
}

/// `(package, Entity.action, why it has none yet)`: an action left without a contract on purpose. Each says what
/// has to change first; the list only shrinks.
const LEFT: &[(&str, &str, &str)] = &[
    (
        "finance",
        "Subscription.change_plans",
        "Takes a list of plans (plans), which cannot be declared yet: the platform has no array type for action parameters (addons/finance/src/subscription.rs:549)",
    ),
    // LEFT-ROWS
];

fn lacks(a: &ActionDef) -> Option<&'static str> {
    let c = a.contract.as_ref()?;
    let returns = c.returns.as_ref().is_some_and(|r| r.as_object().is_some_and(|o| !o.is_empty()));
    if c.effect.is_none() {
        Some("effect")
    } else if !returns {
        Some("returns")
    } else if c.completion.as_deref().is_none_or(|t| t.trim().is_empty()) {
        Some("completion")
    } else {
        None
    }
}

fn check(name: &str) {
    let p = load(name);
    let mut actions: Vec<(String, &ActionDef)> = Vec::new();
    for e in &p.entities {
        actions.extend(e.actions.iter().map(|a| (e.name.clone(), a)));
    }
    for o in &p.manifest.overlays {
        for op in &o.ops {
            if let OverlayOp::AddAction { action } = op {
                actions.push((o.entity.clone(), action));
            }
        }
    }
    assert!(!actions.is_empty(), "{name} has no actions: is the name right?");
    let bad: Vec<String> = actions
        .iter()
        .filter(|(_, a)| !a.hidden)
        .filter(|(e, a)| !LEFT.iter().any(|(p, k, why)| *p == name && *k == format!("{e}.{}", a.name) && !why.is_empty()))
        .filter_map(|(e, a)| match &a.contract {
            None => Some(format!("{e}.{} has no contract", a.name)),
            Some(_) => lacks(a).map(|k| format!("{e}.{} has a contract without {k}", a.name)),
        })
        .collect();
    assert!(bad.is_empty(), "every action a person can press needs a contract with effect, returns and completion:\n{}", bad.join("\n"));
}

#[test]
fn accounting() {
    check("accounting");
}

#[test]
fn selling() {
    check("selling");
}

#[test]
fn buying() {
    check("buying");
}

#[test]
fn inventory() {
    check("inventory");
}

#[test]
fn manufacturing() {
    check("manufacturing");
}

#[test]
fn finance() {
    check("finance");
}

#[test]
fn procurement() {
    check("procurement");
}

#[test]
fn mfg_ops() {
    check("mfg_ops");
}

#[test]
fn stock_ops() {
    check("stock_ops");
}

#[test]
fn wms() {
    check("wms");
}

#[test]
fn ae() {
    check("ae");
}

#[test]
fn au() {
    check("au");
}

#[test]
fn jp() {
    check("jp");
}

#[test]
fn nz() {
    check("nz");
}

#[test]
fn sg() {
    check("sg");
}

#[test]
fn my() {
    check("my");
}

#[test]
fn eu() {
    check("eu");
}

#[test]
fn fr() {
    check("fr");
}

#[test]
fn it() {
    check("it");
}

#[test]
fn pl() {
    check("pl");
}

#[test]
fn es() {
    check("es");
}

#[test]
fn ro() {
    check("ro");
}

#[test]
fn gb() {
    check("gb");
}

#[test]
fn de() {
    check("de");
}

#[test]
fn india() {
    check("india");
}

/// Review 7: steps that submit a stock document (and so post to the ledger) are decisions, never harmless for an agent.
#[test]
fn stock_posting_steps_are_decisions() {
    for (package, entity, action) in [
        ("wms", "Shipment", "hand_over"),
        ("wms", "InboundShipment", "close_receipt"),
        ("wms", "ReturnAuthorization", "receive"),
        ("mes", "ProductionRun", "record_event"),
    ] {
        let p = load(package);
        let a = p.entities.iter().find(|e| e.name == entity).and_then(|e| e.actions.iter().find(|a| a.name == action));
        let agent = a.and_then(|a| a.contract.as_ref()).and_then(|c| c.agent.as_ref()).unwrap_or_else(|| panic!("{entity}.{action} has no agent block"));
        assert_eq!(agent.decides, Some(true), "{entity}.{action} posts stock value: a decision");
    }
}
