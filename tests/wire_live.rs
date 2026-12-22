//! Live record-table wire smoke.
//!
//! Ignored by default. Run against a scratch or shared engine with a table that
//! has a `ROWID` key, `NAME`/`CITY` attributes and a `BALANCE` measure.
//! `DOCKET_TABLE` defaults to `CUSTOMERS`; `DOCKET_TOKEN` is optional (needed
//! when the engine requires auth).
//!
//! ```text
//! $env:DOCKET_ENGINE = 'http://127.0.0.1:8095'
//! $env:DOCKET_TABLE  = 'DOCKET_SMOKE'
//! cargo test --offline --test wire_live -- --ignored --nocapture
//! ```

use docket::store::{HttpStore, RowValues, TableStore};
use docket::wire::Value;
use std::collections::BTreeMap;

fn values(pairs: &[(&str, Value)]) -> RowValues {
    let mut map = BTreeMap::new();
    for (name, value) in pairs {
        map.insert((*name).to_string(), value.clone());
    }
    map
}

#[test]
#[ignore = "needs DOCKET_ENGINE (and optionally DOCKET_TOKEN / DOCKET_TABLE)"]
fn wire_round_trip() {
    let engine = std::env::var("DOCKET_ENGINE").expect("DOCKET_ENGINE");
    let table = std::env::var("DOCKET_TABLE").unwrap_or_else(|_| "CUSTOMERS".to_string());
    let index = format!("{}_CITY", table);

    let mut store = HttpStore::new(engine);
    if let Ok(token) = std::env::var("DOCKET_TOKEN") {
        store = store.with_token(token);
    }

    let tables = store.list_tables().expect("list tables");
    assert!(
        tables.iter().any(|name| name.eq_ignore_ascii_case(&table)),
        "table {} missing from {:?}",
        table,
        tables
    );

    let def = store.describe(&table).expect("describe");
    assert_eq!(def.key, "ROWID");
    assert!(def.fields.iter().any(|field| field.name == "BALANCE"));
    if !def
        .indexes
        .iter()
        .any(|candidate| candidate.field.eq_ignore_ascii_case("CITY"))
    {
        store
            .create_index(&table, &index, "CITY")
            .expect("create index");
    }

    let key = store
        .append(
            &table,
            &values(&[
                ("NAME", Value::Char("Smith".to_string())),
                ("CITY", Value::Char("Berlin".to_string())),
                ("BALANCE", Value::Num(120.5)),
            ]),
        )
        .expect("append");
    assert!(!key.is_empty());

    let page = store.scan(&table, "key", None, 1000, false).expect("scan");
    assert!(
        page.rows.iter().any(|row| row.key == key),
        "appended row missing"
    );
    assert!(page.columns.iter().any(|column| column == "BALANCE"));

    let found = store
        .seek(&table, &index, &Value::Char("Berlin".to_string()))
        .expect("seek");
    assert!(found.is_some(), "seek by CITY found nothing");

    store
        .merge(&table, &key, &values(&[("BALANCE", Value::Num(130.0))]))
        .expect("merge");

    let page = store
        .scan(&table, "key", None, 1000, false)
        .expect("scan after merge");
    let row = page
        .rows
        .iter()
        .find(|row| row.key == key)
        .expect("row after merge");
    match row.get("BALANCE") {
        Some(Value::Num(number)) => assert!((number - 130.0).abs() < 1e-6),
        other => panic!("BALANCE is {:?}", other),
    }

    store.delete_row(&table, &key).expect("delete");
    let visible = store
        .scan(&table, "key", None, 1000, false)
        .expect("scan after delete");
    assert!(!visible.rows.iter().any(|row| row.key == key));
    let all = store
        .scan(&table, "key", None, 1000, true)
        .expect("scan with deleted");
    assert!(all.rows.iter().any(|row| row.key == key));

    store.recall_row(&table, &key).expect("recall");
    let visible = store
        .scan(&table, "key", None, 1000, false)
        .expect("scan after recall");
    assert!(visible.rows.iter().any(|row| row.key == key));
}
