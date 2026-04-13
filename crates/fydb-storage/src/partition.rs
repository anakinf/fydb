//! Basic table partitioning support (RANGE and LIST).
//!
//! A table can be partitioned by one column using either:
//! - `RANGE`: each partition covers a contiguous range (`VALUES LESS THAN`).
//! - `LIST`: each partition covers an explicit set of values (`VALUES IN`).
//!
//! The partition definition is stored alongside the table metadata and used
//! to route INSERT rows to the correct partition bucket.

use serde::{Deserialize, Serialize};

/// How a table is partitioned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PartitionMethod {
    Range,
    List,
}

/// A single partition definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartitionDef {
    pub name: String,
    /// For RANGE: upper bound (exclusive); "MAXVALUE" for the catch-all.
    /// For LIST: comma-separated list of values.
    pub boundary: String,
}

/// Full partition specification for a table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartitionSpec {
    pub method: PartitionMethod,
    pub column: String,
    pub partitions: Vec<PartitionDef>,
}

impl PartitionSpec {
    /// Determine which partition a value belongs to.  Returns the partition name.
    pub fn route(&self, value: &str) -> Option<&str> {
        match self.method {
            PartitionMethod::Range => self.route_range(value),
            PartitionMethod::List => self.route_list(value),
        }
    }

    fn route_range(&self, value: &str) -> Option<&str> {
        let numeric_value: Option<i64> = value.parse().ok();
        for part in &self.partitions {
            if part.boundary.eq_ignore_ascii_case("MAXVALUE") {
                return Some(&part.name);
            }
            if let Some(num) = numeric_value {
                if let Ok(bound) = part.boundary.parse::<i64>() {
                    if num < bound {
                        return Some(&part.name);
                    }
                }
            } else if value < part.boundary.as_str() {
                return Some(&part.name);
            }
        }
        None
    }

    fn route_list(&self, value: &str) -> Option<&str> {
        for part in &self.partitions {
            let members: Vec<&str> = part.boundary.split(',').map(|s| s.trim()).collect();
            if members.iter().any(|m| m.eq_ignore_ascii_case(value)) {
                return Some(&part.name);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_partition_routing() {
        let spec = PartitionSpec {
            method: PartitionMethod::Range,
            column: "year".to_string(),
            partitions: vec![
                PartitionDef { name: "p0".to_string(), boundary: "2000".to_string() },
                PartitionDef { name: "p1".to_string(), boundary: "2010".to_string() },
                PartitionDef { name: "p2".to_string(), boundary: "MAXVALUE".to_string() },
            ],
        };
        assert_eq!(spec.route("1999"), Some("p0"));
        assert_eq!(spec.route("2005"), Some("p1"));
        assert_eq!(spec.route("2020"), Some("p2"));
    }

    #[test]
    fn list_partition_routing() {
        let spec = PartitionSpec {
            method: PartitionMethod::List,
            column: "region".to_string(),
            partitions: vec![
                PartitionDef { name: "p_east".to_string(), boundary: "NY, NJ, CT".to_string() },
                PartitionDef { name: "p_west".to_string(), boundary: "CA, WA, OR".to_string() },
            ],
        };
        assert_eq!(spec.route("NY"), Some("p_east"));
        assert_eq!(spec.route("CA"), Some("p_west"));
        assert_eq!(spec.route("TX"), None);
    }

    #[test]
    fn range_partition_maxvalue_catchall() {
        let spec = PartitionSpec {
            method: PartitionMethod::Range,
            column: "id".to_string(),
            partitions: vec![
                PartitionDef { name: "p0".to_string(), boundary: "100".to_string() },
                PartitionDef { name: "pmax".to_string(), boundary: "MAXVALUE".to_string() },
            ],
        };
        assert_eq!(spec.route("50"), Some("p0"));
        assert_eq!(spec.route("999"), Some("pmax"));
    }
}
