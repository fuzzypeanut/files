//! A limit on concurrent work that members share: a total for the service, and a part of it for each member, so that
//! one member cannot use up what the others need. Whoever finds no place waits in order.

use std::{collections::HashMap, sync::{Arc, Mutex, PoisonError, Weak, atomic::{AtomicUsize, Ordering}}, time::Duration};
use tokio::{sync::{AcquireError, OwnedSemaphorePermit, Semaphore}, time::Instant};
use uuid::Uuid;
use crate::Actor;

/// How long a client may take while somebody waits for its place, in addition to the time that its content needs at
/// SLOWEST bytes a second (about 256 kbit/s). A slow line keeps its place. A client that stands still for PATIENCE loses
/// it, however much it transferred before.
const PATIENCE: Duration = Duration::from_secs(30);
const SLOWEST: usize = 32 * 1024;

type Member = (String, Uuid);

/// Places, and how many requests wait for one.
struct Places { free: Arc<Semaphore>, waiting: AtomicUsize }

/// Counts a waiting request, also one that is given up.
struct Waiting<'a>(&'a AtomicUsize);

impl Drop for Waiting<'_> {
    fn drop(&mut self) { self.0.fetch_sub(1, Ordering::Relaxed); }
}

impl Places {
    fn new(count: usize) -> Arc<Self> { Arc::new(Places { free: Arc::new(Semaphore::new(count)), waiting: AtomicUsize::new(0) }) }

    async fn take(&self) -> Result<OwnedSemaphorePermit, AcquireError> {
        self.waiting.fetch_add(1, Ordering::Relaxed);
        let _waiting = Waiting(&self.waiting);
        self.free.clone().acquire_owned().await
    }
}

pub struct Fair { total: Arc<Places>, each: usize, members: Mutex<HashMap<Member, Weak<Places>>> }

/// A place, until it is dropped.
pub struct Place { _permits: [OwnedSemaphorePermit; 2], own: Arc<Places>, total: Arc<Places>, since: Instant, moved: AtomicUsize }

impl Fair {
    pub fn new(total: usize, each: usize) -> Self {
        Fair { total: Places::new(total), each, members: Mutex::default() }
    }

    pub async fn place(&self, who: &Actor) -> Result<Place, AcquireError> {
        let own = {
            let mut members = self.members.lock().unwrap_or_else(PoisonError::into_inner);
            members.retain(|_, own| own.strong_count() > 0);
            let entry = members.entry((who.organization.clone(), who.id)).or_default();
            entry.upgrade().unwrap_or_else(|| {
                let own = Places::new(self.each);
                *entry = Arc::downgrade(&own);
                own
            })
        };
        let permits = [own.take().await?, self.total.take().await?];
        Ok(Place { _permits: permits, own, total: self.total.clone(), since: Instant::now(), moved: AtomicUsize::new(0) })
    }
}

impl Place {
    /// Counts content that the client has sent or taken.
    pub fn moved(&self, bytes: usize) { self.moved.fetch_add(bytes, Ordering::Relaxed); }

    /// BEGUN is when the client was last asked for something, or offered something.
    fn overdue(&self, begun: Instant) -> bool {
        begun.elapsed() > PATIENCE || self.since.elapsed() > PATIENCE + Duration::from_secs_f64(self.moved.load(Ordering::Relaxed) as f64 / SLOWEST as f64)
    }

    /// Waits for STEP, which depends on the client. `None` when the client has had the place for too long and somebody
    /// waits for it. While nobody does, a client may be as slow as it likes.
    pub async fn client<F: Future>(&self, step: F) -> Option<F::Output> {
        let (mut step, begun) = (std::pin::pin!(step), Instant::now());
        loop {
            let wanted = [&self.own, &self.total].iter().any(|places| places.waiting.load(Ordering::Relaxed) > 0);
            if wanted && self.overdue(begun) { return None }
            if let Ok(done) = tokio::time::timeout(Duration::from_secs(1), step.as_mut()).await { return Some(done) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;

    fn member(id: u128) -> Actor { Actor { organization: "one".into(), id: Uuid::from_u128(id), groups: Vec::new() } }

    #[tokio::test]
    async fn a_member_leaves_places_for_the_others() {
        let fair = Fair::new(3, 2);
        let first = [fair.place(&member(1)).await.unwrap(), fair.place(&member(1)).await.unwrap()];
        assert!(fair.place(&member(1)).now_or_never().is_none(), "the member's own part is used up");
        let _second = fair.place(&member(2)).now_or_never().expect("another member has a place").unwrap();
        assert!(fair.place(&member(3)).now_or_never().is_none(), "the total is used up");
        assert_eq!(fair.total.waiting.load(Ordering::Relaxed), 0, "a request that is given up does not wait any longer");
        drop(first);
        assert!(fair.place(&member(3)).now_or_never().is_some());
        fair.place(&member(4)).await.unwrap();
        assert!(fair.members.lock().unwrap().len() <= 2, "members without a place are forgotten");
    }

    #[tokio::test]
    async fn a_slow_client_keeps_its_place_until_somebody_waits_for_it() {
        let fair = Fair::new(1, 1);
        let mut place = fair.place(&member(1)).await.unwrap();
        let slow = || tokio::time::sleep(Duration::from_millis(1500));
        place.since -= PATIENCE * 2;
        assert!(place.client(slow()).await.is_some(), "nobody waits");
        let other = member(2);
        let mut waiting = std::pin::pin!(fair.place(&other));
        assert!(waiting.as_mut().now_or_never().is_none());
        assert!(place.client(slow()).await.is_none(), "another member waits");
        place.moved(SLOWEST * 120);
        assert!(place.client(slow()).await.is_some(), "the client is slow, but makes progress");
        assert!(place.overdue(Instant::now() - PATIENCE * 2), "the client stands still after much progress");
        place.moved.store(0, Ordering::Relaxed);
        place.since = Instant::now();
        assert!(place.client(slow()).await.is_some(), "the client has not had its time yet");
        drop(place);
        assert!(waiting.await.is_ok());
    }
}
