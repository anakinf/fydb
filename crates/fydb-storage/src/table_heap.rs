use std::path::Path;

use thiserror::Error;

use crate::{
    decode_row_record, encode_row_record, BufferPool, BufferPoolError, PageId, Pager, PagerError,
    RecordCodecError, Row, SlottedPage, SlottedPageError, SlotId,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeapRecordId {
    pub page_id: PageId,
    pub slot_id: SlotId,
}

#[derive(Debug, Error)]
pub enum TableHeapError {
    #[error(transparent)]
    Pager(#[from] PagerError),
    #[error(transparent)]
    BufferPool(#[from] BufferPoolError),
    #[error(transparent)]
    SlottedPage(#[from] SlottedPageError),
    #[error(transparent)]
    RecordCodec(#[from] RecordCodecError),
    #[error("record {0:?} not found")]
    RecordNotFound(HeapRecordId),
}

#[derive(Debug)]
pub struct TableHeap {
    pager: Pager,
    buffer_pool: BufferPool,
}

impl TableHeap {
    pub fn open(path: impl AsRef<Path>, buffer_pool_capacity: usize) -> Result<Self, TableHeapError> {
        Ok(Self {
            pager: Pager::open(path)?,
            buffer_pool: BufferPool::new(buffer_pool_capacity),
        })
    }

    pub fn page_count(&self) -> Result<u64, TableHeapError> {
        Ok(self.pager.page_count()?)
    }

    pub fn insert_record(&mut self, record: &[u8]) -> Result<HeapRecordId, TableHeapError> {
        let page_count = self.pager.page_count()?;
        for page_id in 0..page_count {
            let mut slotted = self.load_slotted_page(page_id)?;
            if slotted.free_space() < record.len() + 4 {
                continue;
            }
            let slot_id = slotted.insert_record(record)?;
            self.store_slotted_page(slotted)?;
            return Ok(HeapRecordId { page_id, slot_id });
        }

        let page_id = self.pager.allocate_page()?;
        let mut slotted = SlottedPage::new(page_id);
        let slot_id = slotted.insert_record(record)?;
        self.store_slotted_page(slotted)?;
        Ok(HeapRecordId { page_id, slot_id })
    }

    pub fn insert_row(&mut self, row: &Row) -> Result<HeapRecordId, TableHeapError> {
        let bytes = encode_row_record(row)?;
        self.insert_record(&bytes)
    }

    pub fn read_record(&mut self, record_id: HeapRecordId) -> Result<Vec<u8>, TableHeapError> {
        let slotted = self.load_slotted_page(record_id.page_id)?;
        slotted
            .read_record(record_id.slot_id)?
            .ok_or(TableHeapError::RecordNotFound(record_id))
    }

    pub fn read_row(&mut self, record_id: HeapRecordId) -> Result<Row, TableHeapError> {
        let bytes = self.read_record(record_id)?;
        Ok(decode_row_record(&bytes)?)
    }

    /// Read all live rows from a given page.
    pub fn read_all_rows_in_page(&mut self, page_id: PageId) -> Result<Vec<Row>, TableHeapError> {
        let slotted = self.load_slotted_page(page_id)?;
        let slot_count = slotted.slot_count();
        let mut rows = Vec::new();
        for slot_id in 0..slot_count {
            if let Ok(Some(bytes)) = slotted.read_record(slot_id) {
                if let Ok(row) = decode_row_record(&bytes) {
                    rows.push(row);
                }
            }
        }
        Ok(rows)
    }

    pub fn delete_record(&mut self, record_id: HeapRecordId) -> Result<(), TableHeapError> {
        let mut slotted = self.load_slotted_page(record_id.page_id)?;
        if slotted.read_record(record_id.slot_id)?.is_none() {
            return Err(TableHeapError::RecordNotFound(record_id));
        }
        slotted.delete_record(record_id.slot_id)?;
        slotted.compact();
        self.store_slotted_page(slotted)?;
        Ok(())
    }

    pub fn flush_all(&mut self) -> Result<(), TableHeapError> {
        for page_id in self.buffer_pool.page_ids() {
            let Some(page) = self.buffer_pool.get(page_id) else {
                continue;
            };
            self.pager.write_page(&page)?;
        }
        Ok(())
    }

    fn load_slotted_page(&mut self, page_id: PageId) -> Result<SlottedPage, TableHeapError> {
        let page = if let Some(page) = self.buffer_pool.get(page_id) {
            page
        } else {
            let page = self.pager.read_page(page_id)?;
            let _ = self.buffer_pool.insert(page.clone())?;
            page
        };
        Ok(SlottedPage::from_page(page))
    }

    fn store_slotted_page(&mut self, slotted: SlottedPage) -> Result<(), TableHeapError> {
        let page = slotted.into_page();
        let page_id = page.id();
        if self.buffer_pool.contains(page_id) {
            let page_clone = page.clone();
            self.buffer_pool.update(page_id, |target| {
                *target = page_clone;
            })?;
        } else {
            let _ = self.buffer_pool.insert(page.clone())?;
            self.buffer_pool.mark_dirty(page_id)?;
        }
        self.pager.write_page(&page)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf, time::{SystemTime, UNIX_EPOCH}};

    use crate::Row;

    use super::{HeapRecordId, TableHeap, TableHeapError};

    fn temp_file(name: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should work")
            .as_nanos();
        std::env::temp_dir().join(format!("fydb-{name}-{unique}.heap"))
    }

    #[test]
    fn table_heap_round_trip_insert_read_delete() {
        let path = temp_file("heap-roundtrip");
        let mut heap = TableHeap::open(&path, 4).expect("heap should open");
        let record_id = heap.insert_record(b"alice").expect("record should insert");
        assert_eq!(heap.read_record(record_id).expect("record should read"), b"alice");
        heap.delete_record(record_id).expect("record should delete");
        let error = heap
            .read_record(record_id)
            .expect_err("deleted record should not be found");
        assert!(matches!(error, TableHeapError::RecordNotFound(HeapRecordId { .. })));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn table_heap_persists_records_across_reopen() {
        let path = temp_file("heap-reopen");
        let record_id = {
            let mut heap = TableHeap::open(&path, 2).expect("heap should open");
            let record_id = heap.insert_record(b"persisted").expect("insert should work");
            heap.flush_all().expect("flush should work");
            record_id
        };

        let mut reopened = TableHeap::open(&path, 2).expect("heap should reopen");
        assert_eq!(
            reopened.read_record(record_id).expect("record should read"),
            b"persisted"
        );
        let _ = fs::remove_file(path);
    }

    #[test]
    fn table_heap_round_trips_versioned_row_records() {
        let path = temp_file("heap-row");
        let mut heap = TableHeap::open(&path, 2).expect("heap should open");
        let row = Row {
            values: vec!["alice".to_string(), "admin".to_string()],
            row_id: 9,
            created_transaction_id: 12,
            deleted_transaction_id: Some(20),
            previous_version_row_id: Some(8),
            lsn: 0,
        };
        let record_id = heap.insert_row(&row).expect("row should insert");
        let loaded = heap.read_row(record_id).expect("row should load");
        assert_eq!(loaded, row);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn table_heap_allocates_multiple_pages_for_many_records() {
        let path = temp_file("heap-pages");
        let mut heap = TableHeap::open(&path, 2).expect("heap should open");
        let payload = vec![b'x'; 900];
        let mut record_ids = Vec::new();
        for _ in 0..10 {
            record_ids.push(heap.insert_record(&payload).expect("insert should work"));
        }

        let distinct_pages = record_ids
            .iter()
            .map(|record_id| record_id.page_id)
            .collect::<std::collections::BTreeSet<_>>();
        assert!(distinct_pages.len() >= 2);
        assert!(heap.page_count().expect("page count should work") >= 2);
        let _ = fs::remove_file(path);
    }
}
