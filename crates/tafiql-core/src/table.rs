//! Tables as the Windowed Fetch engine sees them (ADR 0001).
//!
//! A [`TableInfo`] is what a [`Connection`](crate::Connection) reports when
//! a table is opened; a [`WindowQuery`] is one window request against it.

/// A table (or view) by schema and name, unquoted.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TableRef {
    /// Empty for a name written without a schema: the connection finds it
    /// the way its own statements would, through its search path.
    pub schema: String,
    pub name: String,
}

impl TableRef {
    pub fn new(schema: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            schema: schema.into(),
            name: name.into(),
        }
    }

    /// A table named without a schema, as in `SELECT * FROM items`.
    pub fn unqualified(name: impl Into<String>) -> Self {
        Self::new("", name)
    }

    pub fn is_qualified(&self) -> bool {
        !self.schema.is_empty()
    }
}

/// One column of a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnInfo {
    pub name: String,
    /// The type as the database spells it (`integer`, `character varying(20)`).
    pub type_name: String,
}

/// What a table looks like to the Windowed Fetch engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableInfo {
    pub table: TableRef,
    pub columns: Vec<ColumnInfo>,
    /// Indices into `columns` of the primary key, in key order; empty when
    /// the table has none.
    pub primary_key: Vec<usize>,
    /// The Row Estimate from catalog statistics, when there is one.
    pub row_estimate: Option<u64>,
    /// Rows have a stable physical order (PostgreSQL's `ctid`) that offset
    /// windows can follow when nothing else orders them.
    pub has_physical_order: bool,
}

/// How windows of a table are addressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowseMode {
    /// Keyset windows over the primary key: cheap at any depth, stable
    /// row identity.
    Keyset,
    /// The table has no primary key: OFFSET windows, slower with depth
    /// and unstable if rows change underneath. The UI warns about it.
    Offset,
}

impl TableInfo {
    pub fn browse_mode(&self) -> BrowseMode {
        if self.primary_key.is_empty() {
            BrowseMode::Offset
        } else {
            BrowseMode::Keyset
        }
    }

    /// The columns whose values form a row's keyset key under `sort`, in
    /// comparison order: the sort column, then the primary key.
    pub fn key_columns(&self, sort: Option<Sort>) -> Vec<usize> {
        match sort {
            Some(sort) if self.primary_key != [sort.column] => std::iter::once(sort.column)
                .chain(self.primary_key.iter().copied())
                .collect(),
            _ => self.primary_key.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Ascending,
    Descending,
}

/// A user sort: one column, NULLs last in either direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sort {
    /// Index into [`TableInfo::columns`].
    pub column: usize,
    pub direction: SortDirection,
}

impl Sort {
    /// The sort after a click on the heading of `column`: ascending, then
    /// descending, then none; a click on another column starts ascending.
    pub fn after_click(current: Option<Sort>, column: usize) -> Option<Sort> {
        let direction = match current {
            Some(sort) if sort.column == column => match sort.direction {
                SortDirection::Ascending => SortDirection::Descending,
                SortDirection::Descending => return None,
            },
            _ => SortDirection::Ascending,
        };
        Some(Sort { column, direction })
    }
}

/// A row's keyset key: the text of its [key columns](TableInfo::key_columns),
/// `None` for NULL.
pub type Key = Vec<Option<String>>;

/// One window request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowQuery {
    pub sort: Option<Sort>,
    /// Keyset mode: the key of the last row before the window; `None`
    /// starts at the top. Ignored in offset mode.
    pub after: Option<Key>,
    /// Rows to skip past `after` (or the top) before the window starts.
    pub skip: u64,
    /// Most rows the window holds.
    pub limit: usize,
}
