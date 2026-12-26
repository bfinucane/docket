//! Session model: work areas, cursor cache, SET state and relations.

use crate::error::{DocketError, Result};
use crate::lang::ast::Expr;
use crate::lang::rowset::RowSet;
use crate::screen::Screen;
use crate::store::TableStore;
use crate::wire::{Row, TableDef, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetState {
    /// `SET DELETED ON` hides tombstoned rows.
    pub deleted: bool,
    /// `SET EXACT ON` makes `=` exact; OFF is the dBASE prefix comparison.
    pub exact: bool,
    pub heading: bool,
    pub century: bool,
    pub talk: bool,
}

impl Default for SetState {
    fn default() -> Self {
        Self {
            deleted: false,
            exact: false,
            heading: true,
            century: false,
            talk: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Relation {
    pub expression: Expr,
    pub into: String,
    pub additive: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cursor {
    /// All visible rows for the current order/filter, loaded on first navigation.
    pub rows: Vec<Row>,
    pub pos: usize,
    pub loaded: bool,
    pub found: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Area {
    pub table: Option<TableDef>,
    pub alias: String,
    pub order: String,
    pub filter: Option<Expr>,
    pub locate: Option<Expr>,
    pub relation: Option<Relation>,
    pub cursor: Cursor,
}

pub struct Session {
    pub areas: Vec<Area>,
    pub current: usize,
    pub vars: BTreeMap<String, Value>,
    pub rowsets: BTreeMap<String, RowSet>,
    pub set: SetState,
    pub store: Box<dyn TableStore>,
    pub screen: Screen,
}

impl Session {
    pub fn new(store: Box<dyn TableStore>) -> Self {
        Self {
            areas: vec![Area::default()],
            current: 0,
            vars: BTreeMap::new(),
            rowsets: BTreeMap::new(),
            set: SetState::default(),
            store,
            screen: Screen::new(),
        }
    }

    pub fn area(&self) -> &Area {
        &self.areas[self.current]
    }

    pub fn area_mut(&mut self) -> &mut Area {
        &mut self.areas[self.current]
    }

    pub fn select_area(&mut self, index: usize) -> Result<()> {
        if index == 0 || index > 10 {
            return Err(DocketError::new(
                "invalid_argument",
                "Work area must be 1-10 (A-J).",
            ));
        }
        while self.areas.len() < index {
            self.areas.push(Area::default());
        }
        self.current = index - 1;
        Ok(())
    }

    pub fn open_table(&mut self, name: &str) -> Result<()> {
        let table = self.store.describe(name)?;
        let alias = table.table.clone();
        let order = table.key.clone();
        let area = self.area_mut();
        area.table = Some(table);
        area.alias = alias;
        area.order = order;
        area.filter = None;
        area.locate = None;
        area.relation = None;
        area.cursor = Cursor::default();
        Ok(())
    }

    pub fn close_table(&mut self) {
        *self.area_mut() = Area::default();
    }

    pub fn close_all(&mut self) {
        for area in &mut self.areas {
            *area = Area::default();
        }
        self.current = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MockStore;

    #[test]
    fn opening_a_table_sets_alias_and_order() {
        let mut session = Session::new(Box::new(MockStore::demo()));
        session.open_table("CUSTOMERS").expect("open");
        let area = session.area();
        assert_eq!(area.alias, "CUSTOMERS");
        assert_eq!(area.order, "ROWID");
        assert!(area.table.is_some());
    }

    #[test]
    fn closing_resets_the_area() {
        let mut session = Session::new(Box::new(MockStore::demo()));
        session.open_table("CUSTOMERS").expect("open");
        session.close_table();
        assert!(session.area().table.is_none());
        assert!(session.area().alias.is_empty());
    }

    #[test]
    fn selecting_areas_grows_the_list() {
        let mut session = Session::new(Box::new(MockStore::demo()));
        session.select_area(3).expect("select");
        assert_eq!(session.current, 2);
        assert_eq!(session.areas.len(), 3);
    }
}
