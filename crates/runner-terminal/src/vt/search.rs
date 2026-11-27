//! Safe `!Send`/`!Sync` wrapper around `GhosttySearch`.

use std::marker::PhantomData;
use std::ptr;

use ghostty_vt_sys as sys;

use super::terminal::{RawSelection, Terminal};
use super::{check, Result};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SearchStatus {
    Running,
    FeedRequired,
    Complete,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SearchScroll {
    IfNeeded,
    None,
}

pub(crate) struct Search {
    raw: sys::GhosttySearch,
    _not_send_sync: PhantomData<*mut ()>,
}

impl Search {
    pub(crate) fn new(term: &Terminal) -> Result<Self> {
        let mut raw: sys::GhosttySearch = ptr::null_mut();
        check(unsafe { sys::ghostty_search_new(ptr::null(), &mut raw, term.raw()) })?;
        Ok(Self {
            raw,
            _not_send_sync: PhantomData,
        })
    }

    pub(crate) fn set_needle(&mut self, needle: Option<&str>) -> Result<()> {
        match needle {
            Some(text) if !text.is_empty() => {
                let s = sys::GhosttyString {
                    ptr: text.as_ptr(),
                    len: text.len(),
                };
                check(unsafe {
                    sys::ghostty_search_set(
                        self.raw,
                        sys::GHOSTTY_SEARCH_OPT_NEEDLE,
                        (&raw const s).cast(),
                    )
                })
            }
            _ => check(unsafe {
                sys::ghostty_search_set(self.raw, sys::GHOSTTY_SEARCH_OPT_NEEDLE, ptr::null())
            }),
        }
    }

    pub(crate) fn set_select_scroll(&mut self, scroll: SearchScroll) -> Result<()> {
        let raw = match scroll {
            SearchScroll::IfNeeded => sys::GHOSTTY_SEARCH_SCROLL_IF_NEEDED,
            SearchScroll::None => sys::GHOSTTY_SEARCH_SCROLL_NONE,
        };
        check(unsafe {
            sys::ghostty_search_set(
                self.raw,
                sys::GHOSTTY_SEARCH_OPT_SELECT_SCROLL,
                (&raw const raw).cast(),
            )
        })
    }

    pub(crate) fn run(&mut self) -> Result<()> {
        check(unsafe { sys::ghostty_search_run(self.raw) })
    }

    pub(crate) fn feed(&mut self) -> Result<()> {
        check(unsafe { sys::ghostty_search_feed(self.raw) })
    }

    pub(crate) fn tick(&mut self) -> Result<SearchStatus> {
        let mut status: sys::GhosttySearchStatus = sys::GHOSTTY_SEARCH_STATUS_COMPLETE;
        check(unsafe { sys::ghostty_search_tick(self.raw, &mut status) })?;
        Ok(status_from_raw(status))
    }

    pub(crate) fn status(&self) -> SearchStatus {
        let mut status: sys::GhosttySearchStatus = sys::GHOSTTY_SEARCH_STATUS_COMPLETE;
        unsafe {
            sys::ghostty_search_get(
                self.raw,
                sys::GHOSTTY_SEARCH_DATA_STATUS,
                (&raw mut status).cast(),
            );
        }
        status_from_raw(status)
    }

    pub(crate) fn select_next(&mut self) -> Result<bool> {
        match unsafe { sys::ghostty_search_select_next(self.raw) } {
            sys::GHOSTTY_SUCCESS => Ok(true),
            sys::GHOSTTY_NO_VALUE => Ok(false),
            other => Err(check(other).unwrap_err()),
        }
    }

    pub(crate) fn select_prev(&mut self) -> Result<bool> {
        match unsafe { sys::ghostty_search_select_prev(self.raw) } {
            sys::GHOSTTY_SUCCESS => Ok(true),
            sys::GHOSTTY_NO_VALUE => Ok(false),
            other => Err(check(other).unwrap_err()),
        }
    }

    pub(crate) fn total_matches(&self) -> usize {
        let mut total: usize = 0;
        unsafe {
            sys::ghostty_search_get(
                self.raw,
                sys::GHOSTTY_SEARCH_DATA_TOTAL_MATCHES,
                (&raw mut total).cast(),
            );
        }
        total
    }

    pub(crate) fn selected_index(&self) -> Option<usize> {
        let mut idx: usize = 0;
        let rc = unsafe {
            sys::ghostty_search_get(
                self.raw,
                sys::GHOSTTY_SEARCH_DATA_SELECTED_INDEX,
                (&raw mut idx).cast(),
            )
        };
        (rc == sys::GHOSTTY_SUCCESS).then_some(idx)
    }

    pub(crate) fn selected_match(&self) -> Option<RawSelection> {
        let mut raw = sys::GhosttySelection::default();
        let rc = unsafe {
            sys::ghostty_search_get(
                self.raw,
                sys::GHOSTTY_SEARCH_DATA_SELECTED_MATCH,
                (&raw mut raw).cast(),
            )
        };
        (rc == sys::GHOSTTY_SUCCESS).then_some(RawSelection { raw })
    }

    pub(crate) fn matches(&self) -> Result<Vec<RawSelection>> {
        self.read_selection_buffer(sys::GHOSTTY_SEARCH_DATA_MATCHES)
    }

    pub(crate) fn viewport_matches(&self) -> Result<Vec<RawSelection>> {
        self.read_selection_buffer(sys::GHOSTTY_SEARCH_DATA_VIEWPORT_MATCHES)
    }

    fn read_selection_buffer(&self, key: sys::GhosttySearchData) -> Result<Vec<RawSelection>> {
        let mut query = sys::GhosttySelectionBuffer {
            ptr: ptr::null_mut(),
            cap: 0,
            len: 0,
        };
        let rc = unsafe { sys::ghostty_search_get(self.raw, key, (&raw mut query).cast()) };
        match rc {
            sys::GHOSTTY_SUCCESS if query.len == 0 => Ok(Vec::new()),
            sys::GHOSTTY_OUT_OF_SPACE => {
                let mut buf = vec![sys::GhosttySelection::default(); query.len];
                let mut filled = sys::GhosttySelectionBuffer {
                    ptr: buf.as_mut_ptr(),
                    cap: buf.len(),
                    len: 0,
                };
                check(unsafe { sys::ghostty_search_get(self.raw, key, (&raw mut filled).cast()) })?;
                buf.truncate(filled.len);
                Ok(buf.into_iter().map(|raw| RawSelection { raw }).collect())
            }
            other => Err(check(other).unwrap_err()),
        }
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        unsafe { sys::ghostty_search_free(self.raw) };
    }
}

fn status_from_raw(raw: sys::GhosttySearchStatus) -> SearchStatus {
    match raw {
        sys::GHOSTTY_SEARCH_STATUS_RUNNING => SearchStatus::Running,
        sys::GHOSTTY_SEARCH_STATUS_FEED_REQUIRED => SearchStatus::FeedRequired,
        _ => SearchStatus::Complete,
    }
}
