pub const PAGE_SIZE: usize = 4096;
pub type PageId = u64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    id: PageId,
    lsn: u64,
    data: Vec<u8>,
}

impl Page {
    pub fn new(id: PageId) -> Self {
        Self {
            id,
            lsn: 0,
            data: vec![0; PAGE_SIZE],
        }
    }

    pub fn id(&self) -> PageId {
        self.id
    }

    pub fn lsn(&self) -> u64 {
        self.lsn
    }

    pub fn set_lsn(&mut self, lsn: u64) {
        self.lsn = lsn;
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }

    pub fn data_mut(&mut self) -> &mut [u8] {
        &mut self.data
    }

    pub fn read(&self, offset: usize, len: usize) -> Option<&[u8]> {
        self.data.get(offset..offset.checked_add(len)?)
    }

    pub fn write(&mut self, offset: usize, bytes: &[u8]) -> bool {
        let end = match offset.checked_add(bytes.len()) {
            Some(end) => end,
            None => return false,
        };
        let Some(target) = self.data.get_mut(offset..end) else {
            return false;
        };
        target.copy_from_slice(bytes);
        true
    }

    pub fn zero(&mut self) {
        self.data.fill(0);
        self.lsn = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::{PAGE_SIZE, Page};

    #[test]
    fn page_read_write_round_trip() {
        let mut page = Page::new(7);
        assert!(page.write(16, b"fydb"));
        assert_eq!(page.read(16, 4), Some(&b"fydb"[..]));
        assert_eq!(page.id(), 7);
        assert_eq!(page.lsn(), 0);
    }

    #[test]
    fn page_rejects_out_of_bounds_write() {
        let mut page = Page::new(1);
        assert!(!page.write(PAGE_SIZE - 1, b"ab"));
        assert_eq!(page.read(PAGE_SIZE - 1, 1), Some(&[0][..]));
    }

    #[test]
    fn page_zero_clears_bytes_and_lsn() {
        let mut page = Page::new(3);
        page.set_lsn(42);
        assert!(page.write(0, b"abc"));
        page.zero();
        assert_eq!(page.lsn(), 0);
        assert_eq!(page.read(0, 3), Some(&[0, 0, 0][..]));
    }
}
