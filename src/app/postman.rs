//! The GUI cache is derived from the live tree. A parent edit writes just
//! that parent's private metadata, never a copy of its secrets in every row.
use rustman_formats::import::postman;

use super::AppState;

impl AppState {
    pub(crate) fn refresh_postman_auth(&mut self) {
        for collection in &self.collections {
            let Some(requests) = self.requests.get_mut(&collection.id) else {
                continue;
            };
            for request in requests {
                postman::apply_inherited_auth(request, collection, &self.groups);
            }
        }
        for tab in &mut self.tabs.tabs {
            if postman::inherits_auth(tab.postman.as_deref())
                && let Some(link) = &tab.saved_as
                && let Some(saved) = super::tree::saved_request(&self.requests, link)
                && postman::inherits_auth(saved.postman.as_deref())
            {
                tab.copy_postman_auth(saved);
            }
        }
    }
}
