use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BPlusTree<K, V> {
    order: usize,
    root_id: u64,
    next_node_id: u64,
    nodes: BTreeMap<u64, Node<K, V>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Node<K, V> {
    Internal {
        keys: Vec<K>,
        children: Vec<u64>,
    },
    Leaf {
        keys: Vec<K>,
        values: Vec<V>,
        next_leaf: Option<u64>,
    },
}

#[derive(Debug, Clone)]
struct Split<K> {
    separator: K,
    right_id: u64,
}

impl<K, V> BPlusTree<K, V>
where
    K: Ord + Clone,
    V: Clone,
{
    pub fn new(order: usize) -> Self {
        let order = order.max(3);
        let root_id = 1;
        let mut nodes = BTreeMap::new();
        nodes.insert(
            root_id,
            Node::Leaf {
                keys: Vec::new(),
                values: Vec::new(),
                next_leaf: None,
            },
        );
        Self {
            order,
            root_id,
            next_node_id: root_id + 1,
            nodes,
        }
    }

    pub fn get(&self, key: &K) -> Option<V> {
        let leaf_id = self.find_leaf_id(key)?;
        let Node::Leaf { keys, values, .. } = self.nodes.get(&leaf_id)? else {
            return None;
        };
        keys.binary_search(key)
            .ok()
            .and_then(|index| values.get(index).cloned())
    }

    pub fn insert(&mut self, key: K, value: V) {
        let root_id = self.root_id;
        if let Some(split) = self.insert_into_node(root_id, key, value) {
            let new_root_id = self.allocate_node_id();
            self.nodes.insert(
                new_root_id,
                Node::Internal {
                    keys: vec![split.separator],
                    children: vec![root_id, split.right_id],
                },
            );
            self.root_id = new_root_id;
        }
    }

    pub fn range_scan(&self, start: Option<&K>, end: Option<&K>) -> Vec<(K, V)> {
        let mut result = Vec::new();
        let Some(mut leaf_id) = self.find_first_leaf_id(start) else {
            return result;
        };

        loop {
            let Some(Node::Leaf {
                keys,
                values,
                next_leaf,
            }) = self.nodes.get(&leaf_id)
            else {
                break;
            };

            for (key, value) in keys.iter().cloned().zip(values.iter().cloned()) {
                if start.is_some_and(|lower| key < *lower) {
                    continue;
                }
                if end.is_some_and(|upper| key > *upper) {
                    return result;
                }
                result.push((key, value));
            }

            let Some(next_leaf) = *next_leaf else {
                break;
            };
            leaf_id = next_leaf;
        }

        result
    }

    fn insert_into_node(&mut self, node_id: u64, key: K, value: V) -> Option<Split<K>> {
        let node = self.nodes.remove(&node_id)?;
        match node {
            Node::Leaf {
                mut keys,
                mut values,
                next_leaf,
            } => {
                match keys.binary_search(&key) {
                    Ok(index) => {
                        values[index] = value;
                        self.nodes.insert(
                            node_id,
                            Node::Leaf {
                                keys,
                                values,
                                next_leaf,
                            },
                        );
                        None
                    }
                    Err(index) => {
                        keys.insert(index, key);
                        values.insert(index, value);

                        if keys.len() < self.order {
                            self.nodes.insert(
                                node_id,
                                Node::Leaf {
                                    keys,
                                    values,
                                    next_leaf,
                                },
                            );
                            return None;
                        }

                        let split_at = keys.len() / 2;
                        let right_keys = keys.split_off(split_at);
                        let right_values = values.split_off(split_at);
                        let separator = right_keys.first()?.clone();
                        let right_id = self.allocate_node_id();

                        self.nodes.insert(
                            node_id,
                            Node::Leaf {
                                keys,
                                values,
                                next_leaf: Some(right_id),
                            },
                        );
                        self.nodes.insert(
                            right_id,
                            Node::Leaf {
                                keys: right_keys,
                                values: right_values,
                                next_leaf,
                            },
                        );
                        Some(Split {
                            separator,
                            right_id,
                        })
                    }
                }
            }
            Node::Internal {
                mut keys,
                mut children,
            } => {
                let child_index = upper_bound(&keys, &key);
                let child_id = children[child_index];
                let split = self.insert_into_node(child_id, key, value);

                if let Some(split) = split {
                    let insert_index = upper_bound(&keys, &split.separator);
                    keys.insert(insert_index, split.separator);
                    children.insert(insert_index + 1, split.right_id);
                }

                if keys.len() < self.order {
                    self.nodes
                        .insert(node_id, Node::Internal { keys, children });
                    return None;
                }

                let middle = keys.len() / 2;
                let separator = keys[middle].clone();
                let right_keys = keys.split_off(middle + 1);
                let right_children = children.split_off(middle + 1);
                keys.truncate(middle);
                let right_id = self.allocate_node_id();

                self.nodes
                    .insert(node_id, Node::Internal { keys, children });
                self.nodes.insert(
                    right_id,
                    Node::Internal {
                        keys: right_keys,
                        children: right_children,
                    },
                );
                Some(Split {
                    separator,
                    right_id,
                })
            }
        }
    }

    fn find_leaf_id(&self, key: &K) -> Option<u64> {
        let mut node_id = self.root_id;
        loop {
            match self.nodes.get(&node_id)? {
                Node::Leaf { .. } => return Some(node_id),
                Node::Internal { keys, children } => {
                    node_id = children[upper_bound(keys, key)];
                }
            }
        }
    }

    fn find_first_leaf_id(&self, start: Option<&K>) -> Option<u64> {
        let Some(start) = start else {
            return self.leftmost_leaf_id();
        };
        self.find_leaf_id(start)
    }

    fn leftmost_leaf_id(&self) -> Option<u64> {
        let mut node_id = self.root_id;
        loop {
            match self.nodes.get(&node_id)? {
                Node::Leaf { .. } => return Some(node_id),
                Node::Internal { children, .. } => node_id = *children.first()?,
            }
        }
    }

    fn allocate_node_id(&mut self) -> u64 {
        let node_id = self.next_node_id;
        self.next_node_id += 1;
        node_id
    }
}

fn upper_bound<K>(keys: &[K], target: &K) -> usize
where
    K: Ord,
{
    let mut low = 0_usize;
    let mut high = keys.len();
    while low < high {
        let mid = (low + high) / 2;
        if &keys[mid] <= target {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    low
}

#[cfg(test)]
mod tests {
    use super::BPlusTree;

    #[test]
    fn bplus_tree_insert_and_get_round_trip() {
        let mut tree = BPlusTree::new(3);
        tree.insert(10, "ten");
        tree.insert(5, "five");
        tree.insert(20, "twenty");

        assert_eq!(tree.get(&5), Some("five"));
        assert_eq!(tree.get(&10), Some("ten"));
        assert_eq!(tree.get(&20), Some("twenty"));
        assert_eq!(tree.get(&99), None);
    }

    #[test]
    fn bplus_tree_updates_existing_key() {
        let mut tree = BPlusTree::new(4);
        tree.insert(7, "old");
        tree.insert(7, "new");
        assert_eq!(tree.get(&7), Some("new"));
    }

    #[test]
    fn bplus_tree_range_scan_returns_sorted_rows_across_splits() {
        let mut tree = BPlusTree::new(3);
        for value in [8, 3, 1, 6, 4, 7, 10, 14, 13] {
            tree.insert(value, value * 10);
        }

        let rows = tree.range_scan(Some(&4), Some(&10));
        assert_eq!(rows, vec![(4, 40), (6, 60), (7, 70), (8, 80), (10, 100)]);
    }

    #[test]
    fn bplus_tree_full_scan_uses_leaf_links() {
        let mut tree = BPlusTree::new(3);
        for value in 1..=6 {
            tree.insert(value, value);
        }

        let rows = tree.range_scan(None, None);
        assert_eq!(rows, vec![(1, 1), (2, 2), (3, 3), (4, 4), (5, 5), (6, 6)]);
    }
}
