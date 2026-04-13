use std::collections::{BTreeMap, VecDeque};

use thiserror::Error;

use crate::{Page, PageId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferPoolStats {
    pub capacity: usize,
    pub resident_pages: usize,
    pub dirty_pages: usize,
    pub pinned_pages: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BufferPoolError {
    #[error("buffer pool is full and all pages are pinned")]
    CapacityExhausted,
    #[error("page {0} not found")]
    PageNotFound(PageId),
    #[error("page {0} is not pinned")]
    PageNotPinned(PageId),
}

#[derive(Debug, Clone)]
struct BufferFrame {
    page: Page,
    dirty: bool,
    pin_count: usize,
}

#[derive(Debug, Clone)]
pub struct BufferPool {
    capacity: usize,
    frames: BTreeMap<PageId, BufferFrame>,
    lru: VecDeque<PageId>,
}

impl BufferPool {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            frames: BTreeMap::new(),
            lru: VecDeque::new(),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn contains(&self, page_id: PageId) -> bool {
        self.frames.contains_key(&page_id)
    }

    pub fn page_ids(&self) -> Vec<PageId> {
        self.frames.keys().copied().collect()
    }

    pub fn stats(&self) -> BufferPoolStats {
        BufferPoolStats {
            capacity: self.capacity,
            resident_pages: self.frames.len(),
            dirty_pages: self.frames.values().filter(|frame| frame.dirty).count(),
            pinned_pages: self
                .frames
                .values()
                .filter(|frame| frame.pin_count > 0)
                .count(),
        }
    }

    pub fn insert(&mut self, page: Page) -> Result<Option<Page>, BufferPoolError> {
        let page_id = page.id();
        if let Some(frame) = self.frames.get_mut(&page_id) {
            frame.page = page;
            self.touch(page_id);
            return Ok(None);
        }

        let evicted = if self.frames.len() >= self.capacity {
            Some(self.evict_one()?)
        } else {
            None
        };

        self.frames.insert(
            page_id,
            BufferFrame {
                page,
                dirty: false,
                pin_count: 0,
            },
        );
        self.touch(page_id);
        Ok(evicted)
    }

    pub fn get(&mut self, page_id: PageId) -> Option<Page> {
        let page = self.frames.get(&page_id).map(|frame| frame.page.clone())?;
        self.touch(page_id);
        Some(page)
    }

    pub fn update<F>(&mut self, page_id: PageId, mutator: F) -> Result<(), BufferPoolError>
    where
        F: FnOnce(&mut Page),
    {
        let Some(frame) = self.frames.get_mut(&page_id) else {
            return Err(BufferPoolError::PageNotFound(page_id));
        };
        mutator(&mut frame.page);
        frame.dirty = true;
        self.touch(page_id);
        Ok(())
    }

    pub fn mark_dirty(&mut self, page_id: PageId) -> Result<(), BufferPoolError> {
        let Some(frame) = self.frames.get_mut(&page_id) else {
            return Err(BufferPoolError::PageNotFound(page_id));
        };
        frame.dirty = true;
        self.touch(page_id);
        Ok(())
    }

    pub fn pin(&mut self, page_id: PageId) -> Result<(), BufferPoolError> {
        let Some(frame) = self.frames.get_mut(&page_id) else {
            return Err(BufferPoolError::PageNotFound(page_id));
        };
        frame.pin_count = frame.pin_count.saturating_add(1);
        self.touch(page_id);
        Ok(())
    }

    pub fn unpin(&mut self, page_id: PageId) -> Result<(), BufferPoolError> {
        let Some(frame) = self.frames.get_mut(&page_id) else {
            return Err(BufferPoolError::PageNotFound(page_id));
        };
        if frame.pin_count == 0 {
            return Err(BufferPoolError::PageNotPinned(page_id));
        }
        frame.pin_count -= 1;
        self.touch(page_id);
        Ok(())
    }

    fn evict_one(&mut self) -> Result<Page, BufferPoolError> {
        for _ in 0..self.lru.len() {
            let Some(candidate_id) = self.lru.pop_front() else {
                break;
            };
            let Some(frame) = self.frames.get(&candidate_id) else {
                continue;
            };
            if frame.pin_count > 0 {
                self.lru.push_back(candidate_id);
                continue;
            }
            let frame = self
                .frames
                .remove(&candidate_id)
                .ok_or(BufferPoolError::PageNotFound(candidate_id))?;
            return Ok(frame.page);
        }
        Err(BufferPoolError::CapacityExhausted)
    }

    fn touch(&mut self, page_id: PageId) {
        self.lru.retain(|candidate| *candidate != page_id);
        self.lru.push_back(page_id);
    }
}

#[cfg(test)]
mod tests {
    use crate::Page;

    use super::{BufferPool, BufferPoolError};

    #[test]
    fn buffer_pool_evicts_lru_unpinned_page() {
        let mut pool = BufferPool::new(2);
        pool.insert(Page::new(1)).expect("insert page 1");
        pool.insert(Page::new(2)).expect("insert page 2");
        let _ = pool.get(2).expect("page 2 should exist");
        let evicted = pool
            .insert(Page::new(3))
            .expect("insert page 3 should evict one page");
        assert_eq!(evicted.expect("page should be evicted").id(), 1);
        assert!(!pool.contains(1));
        assert!(pool.contains(2));
        assert!(pool.contains(3));
    }

    #[test]
    fn buffer_pool_refuses_to_evict_all_pinned_pages() {
        let mut pool = BufferPool::new(1);
        pool.insert(Page::new(1)).expect("insert page 1");
        pool.pin(1).expect("pin page 1");
        let error = pool
            .insert(Page::new(2))
            .expect_err("all pinned pages should block eviction");
        assert_eq!(error, BufferPoolError::CapacityExhausted);
    }

    #[test]
    fn buffer_pool_tracks_dirty_and_pin_stats() {
        let mut pool = BufferPool::new(2);
        pool.insert(Page::new(9)).expect("insert page");
        pool.pin(9).expect("pin page");
        pool.update(9, |page| {
            page.set_lsn(99);
            assert!(page.write(0, b"fydb"));
        })
        .expect("update page");

        let stats = pool.stats();
        assert_eq!(stats.capacity, 2);
        assert_eq!(stats.resident_pages, 1);
        assert_eq!(stats.dirty_pages, 1);
        assert_eq!(stats.pinned_pages, 1);
        assert_eq!(pool.get(9).expect("page should exist").lsn(), 99);
    }
}
