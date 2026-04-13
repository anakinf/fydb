use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use thiserror::Error;

use crate::{Page, PageId, PAGE_SIZE};

#[derive(Debug, Error)]
pub enum PagerError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("page {0} is outside the allocated file range")]
    PageOutOfRange(PageId),
}

#[derive(Debug)]
pub struct Pager {
    path: PathBuf,
    file: File,
}

impl Pager {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, PagerError> {
        let path = path.as_ref().to_path_buf();
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)?;
        Ok(Self { path, file })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn page_count(&self) -> Result<u64, PagerError> {
        let len = self.file.metadata()?.len();
        Ok(len / PAGE_SIZE as u64)
    }

    pub fn allocate_page(&mut self) -> Result<PageId, PagerError> {
        let page_id = self.page_count()?;
        let page = Page::new(page_id);
        self.write_page(&page)?;
        Ok(page_id)
    }

    pub fn read_page(&mut self, page_id: PageId) -> Result<Page, PagerError> {
        if page_id >= self.page_count()? {
            return Err(PagerError::PageOutOfRange(page_id));
        }
        let mut buffer = vec![0_u8; PAGE_SIZE];
        self.file.seek(SeekFrom::Start(offset_for(page_id)))?;
        self.file.read_exact(&mut buffer)?;
        let mut page = Page::new(page_id);
        page.data_mut().copy_from_slice(&buffer);
        Ok(page)
    }

    pub fn write_page(&mut self, page: &Page) -> Result<(), PagerError> {
        self.file.seek(SeekFrom::Start(offset_for(page.id())))?;
        self.file.write_all(page.data())?;
        self.file.flush()?;
        Ok(())
    }
}

fn offset_for(page_id: PageId) -> u64 {
    page_id * PAGE_SIZE as u64
}

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf, time::{SystemTime, UNIX_EPOCH}};

    use crate::Page;

    use super::{Pager, PagerError};

    fn temp_file(name: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should be monotonic enough")
            .as_nanos();
        std::env::temp_dir().join(format!("fydb-{name}-{unique}.pages"))
    }

    #[test]
    fn pager_allocates_writes_and_reads_pages() {
        let path = temp_file("pager-roundtrip");
        let mut pager = Pager::open(&path).expect("pager should open");
        let page_id = pager.allocate_page().expect("page should allocate");
        let mut page = Page::new(page_id);
        assert!(page.write(0, b"fydb"));
        pager.write_page(&page).expect("page should write");

        let loaded = pager.read_page(page_id).expect("page should read");
        assert_eq!(loaded.read(0, 4), Some(&b"fydb"[..]));

        let _ = fs::remove_file(path);
    }

    #[test]
    fn pager_rejects_out_of_range_reads() {
        let path = temp_file("pager-range");
        let mut pager = Pager::open(&path).expect("pager should open");
        let error = pager.read_page(0).expect_err("empty pager should reject read");
        assert!(matches!(error, PagerError::PageOutOfRange(0)));
        let _ = fs::remove_file(path);
    }
}
