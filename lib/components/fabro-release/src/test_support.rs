//! Planning providers for tests of the code around them: one that can only be
//! read, as a tracker behind a read-only token is, and one that is down.

use std::io;

use async_trait::async_trait;

use crate::{
    PlannedItem, PlannedItemChange, PlannedItemDraft, PlannedItemKey, PlannedItemProgress,
    PlannedItemQuery, PlanningCapabilities, PlanningError, PlanningOperation, PlanningProvider,
};

/// Lists the items it is given and supports nothing else.
#[derive(Debug, Clone, Default)]
pub struct ReadOnlyPlanningProvider {
    pub items: Vec<PlannedItem>,
}

fn unsupported<T>(operation: PlanningOperation) -> Result<T, PlanningError> {
    Err(PlanningError::Unsupported { operation })
}

#[async_trait]
impl PlanningProvider for ReadOnlyPlanningProvider {
    fn capabilities(&self) -> PlanningCapabilities {
        PlanningCapabilities::default()
    }

    async fn list_items(
        &self,
        query: &PlannedItemQuery,
    ) -> Result<Vec<PlannedItem>, PlanningError> {
        Ok(self
            .items
            .iter()
            .filter(|item| match query {
                PlannedItemQuery::All => true,
                PlannedItemQuery::Unscheduled => item.release.is_none(),
                PlannedItemQuery::Releases(releases) => item
                    .release
                    .as_ref()
                    .is_some_and(|release| releases.contains(release)),
            })
            .cloned()
            .collect())
    }

    async fn get_item(&self, key: &PlannedItemKey) -> Result<Option<PlannedItem>, PlanningError> {
        Ok(self.items.iter().find(|item| &item.key == key).cloned())
    }

    async fn create_item(&self, _draft: PlannedItemDraft) -> Result<PlannedItem, PlanningError> {
        unsupported(PlanningOperation::Create)
    }

    async fn update_item(
        &self,
        _key: &PlannedItemKey,
        change: PlannedItemChange,
    ) -> Result<PlannedItem, PlanningError> {
        unsupported(
            change
                .operations()
                .first()
                .copied()
                .unwrap_or(PlanningOperation::Edit),
        )
    }

    async fn delete_item(&self, _key: &PlannedItemKey) -> Result<(), PlanningError> {
        unsupported(PlanningOperation::Delete)
    }

    async fn report_progress(
        &self,
        _key: &PlannedItemKey,
        _progress: &PlannedItemProgress,
    ) -> Result<(), PlanningError> {
        Ok(())
    }
}

/// Fails every call, as a tracker that is down does.
#[derive(Debug, Clone, Copy, Default)]
pub struct FailingPlanningProvider;

fn unavailable<T>() -> Result<T, PlanningError> {
    Err(PlanningError::Unavailable {
        source: Box::new(io::Error::other("the tracker is down")),
    })
}

#[async_trait]
impl PlanningProvider for FailingPlanningProvider {
    fn capabilities(&self) -> PlanningCapabilities {
        PlanningCapabilities {
            create:  true,
            edit:    true,
            assign:  true,
            reorder: true,
            delete:  true,
        }
    }

    async fn list_items(
        &self,
        _query: &PlannedItemQuery,
    ) -> Result<Vec<PlannedItem>, PlanningError> {
        unavailable()
    }

    async fn get_item(&self, _key: &PlannedItemKey) -> Result<Option<PlannedItem>, PlanningError> {
        unavailable()
    }

    async fn create_item(&self, _draft: PlannedItemDraft) -> Result<PlannedItem, PlanningError> {
        unavailable()
    }

    async fn update_item(
        &self,
        _key: &PlannedItemKey,
        _change: PlannedItemChange,
    ) -> Result<PlannedItem, PlanningError> {
        unavailable()
    }

    async fn delete_item(&self, _key: &PlannedItemKey) -> Result<(), PlanningError> {
        unavailable()
    }

    async fn report_progress(
        &self,
        _key: &PlannedItemKey,
        _progress: &PlannedItemProgress,
    ) -> Result<(), PlanningError> {
        unavailable()
    }
}
