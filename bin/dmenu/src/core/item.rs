//! Menu item and pagination data structures (platform-independent).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Vertical,
    Horizontal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemKind {
    Normal,
    Numbat(String),
    NumbatLoading,
    /// Native launcher entry (e.g., Windows Start Menu shortcut or PATH executable).
    #[allow(dead_code)]
    AppLaunch {
        target: String,
    },
    /// Fish shell completion candidate (`Tab` replaces current token; `Enter` runs input as-is).
    FishCompletion {
        token: String,
        description: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct Item {
    pub text: String,
    pub out: bool,
    pub width: i32,
    pub kind: ItemKind,
}

impl Item {
    pub fn normal(text: String, width: i32) -> Self {
        Self {
            text,
            out: false,
            width,
            kind: ItemKind::Normal,
        }
    }

    #[allow(dead_code)]
    pub fn app(display: String, target: String, width: i32) -> Self {
        Self {
            text: display,
            out: false,
            width,
            kind: ItemKind::AppLaunch { target },
        }
    }

    pub fn numbat(value: String, width: i32) -> Self {
        Self {
            text: format!("= {}", value),
            out: false,
            width,
            kind: ItemKind::Numbat(value),
        }
    }

    pub fn numbat_loading(width: i32) -> Self {
        Self {
            text: "= loading...".to_owned(),
            out: false,
            width,
            kind: ItemKind::NumbatLoading,
        }
    }

    pub fn fish_completion(token: String, description: Option<String>, width: i32) -> Self {
        Self {
            text: token.clone(),
            out: false,
            width,
            kind: ItemKind::FishCompletion { token, description },
        }
    }
}

#[derive(Debug, Clone)]
pub struct Partition {
    pub data: Vec<Item>,
    pub leftover: i32,
}

impl Partition {
    pub fn new(data: Vec<Item>, leftover: i32) -> Self {
        Self { data, leftover }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.data.len()
    }

    #[inline]
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Decompose a flat match index `curr` into `(index_within_partition, partition_index)`.
    pub fn decompose(partitions: &[Self], curr: usize) -> (usize, usize) {
        let mut partition_i = curr;
        let mut partition = 0;
        for p in partitions {
            if partition_i >= p.len() {
                partition_i -= p.len();
                partition += 1;
            } else {
                break;
            }
        }
        (partition_i, partition)
    }
}

impl std::ops::Index<usize> for Partition {
    type Output = Item;

    fn index(&self, index: usize) -> &Item {
        &self.data[index]
    }
}

#[derive(Debug, Default)]
pub struct Items {
    pub data: Vec<Item>,
    pub cached_partitions: Vec<Partition>,
    pub curr: usize,
    pub scroll_offset: usize,
}

impl Items {
    pub fn new(data: Vec<Item>) -> Self {
        Self {
            data,
            cached_partitions: Vec::new(),
            curr: 0,
            scroll_offset: 0,
        }
    }

    pub fn total_matches(&self) -> usize {
        self.cached_partitions.iter().map(Partition::len).sum()
    }

    pub fn selected(&self) -> Option<&Item> {
        if self.cached_partitions.is_empty() {
            return None;
        }
        let (pi, p) = Partition::decompose(&self.cached_partitions, self.curr);
        self.cached_partitions
            .get(p)
            .and_then(|part| part.data.get(pi))
    }
}
