//! A limit on concurrent work that members share: a total for the service, and a part of it for each member, so that
//! one member cannot use up what the others need. Whoever finds no place waits in order.

use std::{collections::HashMap, sync::{Arc, Mutex, PoisonError, Weak}};
use tokio::sync::{AcquireError, OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;
use crate::Actor;

type Member = (String, Uuid);

pub struct Fair { total: Arc<Semaphore>, each: usize, members: Mutex<HashMap<Member, Weak<Semaphore>>> }

/// A place, until it is dropped.
pub struct Place { _own: OwnedSemaphorePermit, _total: OwnedSemaphorePermit }

impl Fair {
    pub fn new(total: usize, each: usize) -> Self {
        Fair { total: Arc::new(Semaphore::new(total)), each, members: Mutex::default() }
    }

    pub async fn place(&self, who: &Actor) -> Result<Place, AcquireError> {
        let own = {
            let mut members = self.members.lock().unwrap_or_else(PoisonError::into_inner);
            members.retain(|_, own| own.strong_count() > 0);
            let entry = members.entry((who.organization.clone(), who.id)).or_default();
            entry.upgrade().unwrap_or_else(|| {
                let own = Arc::new(Semaphore::new(self.each));
                *entry = Arc::downgrade(&own);
                own
            })
        };
        let own = own.acquire_owned().await?;
        Ok(Place { _own: own, _total: self.total.clone().acquire_owned().await? })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;

    #[tokio::test]
    async fn a_member_leaves_places_for_the_others() {
        let member = |id| Actor { organization: "one".into(), id: Uuid::from_u128(id), groups: Vec::new() };
        let fair = Fair::new(3, 2);
        let first = [fair.place(&member(1)).await.unwrap(), fair.place(&member(1)).await.unwrap()];
        assert!(fair.place(&member(1)).now_or_never().is_none(), "the member's own part is used up");
        let _second = fair.place(&member(2)).now_or_never().expect("another member has a place").unwrap();
        assert!(fair.place(&member(3)).now_or_never().is_none(), "the total is used up");
        drop(first);
        assert!(fair.place(&member(3)).now_or_never().is_some());
        fair.place(&member(4)).await.unwrap();
        assert!(fair.members.lock().unwrap().len() <= 2, "members without a place are forgotten");
    }
}
