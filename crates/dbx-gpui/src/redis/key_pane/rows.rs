//! The pane's visible rows as shared chunks (P5.2 fix I3): a flat list appends a page as one more chunk, so a
//! page costs O(page) and the earlier chunks (and their lazily built id maps) are never rebuilt.

use std::rc::Rc;

use crate::redis::tree::FlatRows;
use crate::widgets::virtual_list::{RowId, RowMeta, RowSource};

#[derive(Clone, Default)]
pub struct Rows {
    chunks: Vec<Rc<FlatRows>>,
    /// `starts[i]` is the position of chunk `i`'s first row.
    starts: Vec<usize>,
    len: usize,
}

impl Rows {
    pub fn empty() -> Rows {
        Rows::default()
    }

    pub fn from_flat(rows: FlatRows) -> Rows {
        Rows::empty().appended(rows)
    }

    /// These rows followed by `more`; the existing chunks are shared, not copied.
    pub fn appended(&self, more: FlatRows) -> Rows {
        let mut next = self.clone();
        if !more.is_empty() {
            next.starts.push(next.len);
            next.len += more.len();
            next.chunks.push(Rc::new(more));
        }
        next
    }

    pub fn ids(&self) -> impl Iterator<Item = RowId> + '_ {
        self.chunks.iter().flat_map(|chunk| chunk.ids())
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Test seam: the address of each chunk, to see which ones a later append shared.
    pub fn chunk_ptrs(&self) -> Vec<usize> {
        self.chunks.iter().map(|chunk| Rc::as_ptr(chunk) as usize).collect()
    }
}

impl RowSource for Rows {
    fn len(&self) -> usize {
        self.len
    }

    fn row(&self, ix: usize) -> Option<RowMeta> {
        if ix >= self.len {
            return None;
        }
        let chunk = self.starts.partition_point(|&start| start <= ix) - 1;
        self.chunks[chunk].row(ix - self.starts[chunk])
    }

    fn index_of(&self, id: &RowId) -> Option<usize> {
        self.chunks.iter().zip(&self.starts).find_map(|(chunk, start)| chunk.index_of(id).map(|ix| ix + start))
    }
}
