use thiserror::Error;

use crate::{Page, PageId, PAGE_SIZE};

const HEADER_SIZE: usize = 6;
const SLOT_ENTRY_SIZE: usize = 4;

pub type SlotId = u16;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SlottedPageError {
    #[error("record does not fit into page")]
    NotEnoughSpace,
    #[error("slot {0} not found")]
    SlotNotFound(SlotId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlottedPage {
    page: Page,
}

impl SlottedPage {
    pub fn new(page_id: PageId) -> Self {
        let mut page = Page::new(page_id);
        write_u16(page.data_mut(), 0, HEADER_SIZE as u16);
        write_u16(page.data_mut(), 2, PAGE_SIZE as u16);
        write_u16(page.data_mut(), 4, 0);
        Self { page }
    }

    pub fn from_page(page: Page) -> Self {
        if read_u16(page.data(), 0) == 0 || read_u16(page.data(), 2) == 0 {
            return Self::new(page.id());
        }
        Self { page }
    }

    pub fn page(&self) -> &Page {
        &self.page
    }

    pub fn into_page(self) -> Page {
        self.page
    }

    pub fn slot_count(&self) -> SlotId {
        read_u16(self.page.data(), 4)
    }

    pub fn free_space(&self) -> usize {
        usize::from(read_u16(self.page.data(), 2))
            .saturating_sub(usize::from(read_u16(self.page.data(), 0)))
    }

    pub fn insert_record(&mut self, record: &[u8]) -> Result<SlotId, SlottedPageError> {
        let reusable_slot = (0..self.slot_count()).find(|slot_id| self.slot_len(*slot_id) == 0);
        let slot_id = reusable_slot.unwrap_or(self.slot_count());
        let additional_slot_bytes = usize::from(reusable_slot.is_none()) * SLOT_ENTRY_SIZE;
        if self.free_space() < record.len() + additional_slot_bytes {
            return Err(SlottedPageError::NotEnoughSpace);
        }

        let free_end = usize::from(read_u16(self.page.data(), 2));
        let record_start = free_end - record.len();
        self.page.data_mut()[record_start..free_end].copy_from_slice(record);
        self.set_slot(slot_id, record_start as u16, record.len() as u16);
        write_u16(self.page.data_mut(), 2, record_start as u16);

        if reusable_slot.is_none() {
            let slot_count = self.slot_count() + 1;
            write_u16(self.page.data_mut(), 4, slot_count);
            let free_start = HEADER_SIZE + usize::from(slot_count) * SLOT_ENTRY_SIZE;
            write_u16(self.page.data_mut(), 0, free_start as u16);
        }

        Ok(slot_id)
    }

    pub fn read_record(&self, slot_id: SlotId) -> Result<Option<Vec<u8>>, SlottedPageError> {
        if slot_id >= self.slot_count() {
            return Err(SlottedPageError::SlotNotFound(slot_id));
        }
        let len = self.slot_len(slot_id);
        if len == 0 {
            return Ok(None);
        }
        let offset = usize::from(self.slot_offset(slot_id));
        let len = usize::from(len);
        Ok(Some(self.page.data()[offset..offset + len].to_vec()))
    }

    pub fn delete_record(&mut self, slot_id: SlotId) -> Result<(), SlottedPageError> {
        if slot_id >= self.slot_count() {
            return Err(SlottedPageError::SlotNotFound(slot_id));
        }
        self.set_slot(slot_id, 0, 0);
        Ok(())
    }

    pub fn compact(&mut self) {
        let slot_count = self.slot_count();
        let mut live_records = Vec::new();
        for slot_id in 0..slot_count {
            let len = self.slot_len(slot_id);
            if len == 0 {
                continue;
            }
            let offset = usize::from(self.slot_offset(slot_id));
            let len = usize::from(len);
            live_records.push((slot_id, self.page.data()[offset..offset + len].to_vec()));
        }

        let free_start = HEADER_SIZE + usize::from(slot_count) * SLOT_ENTRY_SIZE;
        let data = self.page.data_mut();
        data[free_start..].fill(0);
        write_u16(data, 0, free_start as u16);

        let mut free_end = PAGE_SIZE;
        for (slot_id, record) in live_records.into_iter().rev() {
            free_end -= record.len();
            data[free_end..free_end + record.len()].copy_from_slice(&record);
            let entry_offset = slot_entry_offset(slot_id);
            write_u16(data, entry_offset, free_end as u16);
            write_u16(data, entry_offset + 2, record.len() as u16);
        }
        write_u16(data, 2, free_end as u16);
    }

    fn set_slot(&mut self, slot_id: SlotId, offset: u16, len: u16) {
        let entry_offset = slot_entry_offset(slot_id);
        let data = self.page.data_mut();
        write_u16(data, entry_offset, offset);
        write_u16(data, entry_offset + 2, len);
    }

    fn slot_offset(&self, slot_id: SlotId) -> u16 {
        read_u16(self.page.data(), slot_entry_offset(slot_id))
    }

    fn slot_len(&self, slot_id: SlotId) -> u16 {
        read_u16(self.page.data(), slot_entry_offset(slot_id) + 2)
    }
}

fn slot_entry_offset(slot_id: SlotId) -> usize {
    HEADER_SIZE + usize::from(slot_id) * SLOT_ENTRY_SIZE
}

fn read_u16(data: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([data[offset], data[offset + 1]])
}

fn write_u16(data: &mut [u8], offset: usize, value: u16) {
    let bytes = value.to_le_bytes();
    data[offset..offset + 2].copy_from_slice(&bytes);
}

#[cfg(test)]
mod tests {
    use super::{SlottedPage, SlottedPageError};

    #[test]
    fn slotted_page_inserts_and_reads_records() {
        let mut page = SlottedPage::new(1);
        let first = page.insert_record(b"alice").expect("insert first record");
        let second = page.insert_record(b"bob").expect("insert second record");

        assert_eq!(first, 0);
        assert_eq!(second, 1);
        assert_eq!(page.read_record(0).expect("read slot 0"), Some(b"alice".to_vec()));
        assert_eq!(page.read_record(1).expect("read slot 1"), Some(b"bob".to_vec()));
    }

    #[test]
    fn slotted_page_compact_reclaims_deleted_space() {
        let mut page = SlottedPage::new(2);
        let first = page.insert_record(b"alpha").expect("insert first");
        let second = page.insert_record(b"beta").expect("insert second");
        let before = page.free_space();

        page.delete_record(first).expect("delete first");
        page.compact();

        assert!(page.free_space() > before);
        assert_eq!(page.read_record(second).expect("read second"), Some(b"beta".to_vec()));
        assert_eq!(page.read_record(first).expect("read deleted"), None);
    }

    #[test]
    fn slotted_page_reuses_deleted_slot() {
        let mut page = SlottedPage::new(3);
        let first = page.insert_record(b"left").expect("insert first");
        let _second = page.insert_record(b"right").expect("insert second");
        page.delete_record(first).expect("delete first");
        page.compact();

        let reused = page.insert_record(b"fresh").expect("insert reused");
        assert_eq!(reused, first);
        assert_eq!(page.read_record(reused).expect("read reused"), Some(b"fresh".to_vec()));
    }

    #[test]
    fn slotted_page_rejects_oversized_record() {
        let mut page = SlottedPage::new(4);
        let error = page
            .insert_record(&vec![1_u8; 5000])
            .expect_err("oversized record should fail");
        assert_eq!(error, SlottedPageError::NotEnoughSpace);
    }
}
