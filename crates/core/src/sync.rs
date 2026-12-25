//! Poison-tolerant synchronization helpers shared across PulseScribe crates.
//!
//! Recovers the inner guard when a thread panics while holding a `Mutex` or `RwLock`
//! instead of cascading panics across unrelated threads.

use std::sync::{Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// Acquire a [`Mutex`] guard, recovering the inner value if the lock was poisoned.
pub fn lock_unpoisoned<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Acquire a shared [`RwLock`] read guard, recovering the inner value if the lock was poisoned.
pub fn read_unpoisoned<T: ?Sized>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

/// Acquire an exclusive [`RwLock`] write guard, recovering the inner value if the lock was poisoned.
pub fn write_unpoisoned<T: ?Sized>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, RwLock};
    use std::thread;

    use super::*;

    #[test]
    fn helpers_recover_cleanly_from_poisoned_locks() {
        let mutex = Arc::new(Mutex::new(10u32));
        let mutex_clone = Arc::clone(&mutex);
        let _ = thread::spawn(move || {
            let mut guard = mutex_clone.lock().unwrap();
            *guard = 42;
            panic!("poison mutex");
        })
        .join();
        assert!(mutex.is_poisoned());
        {
            let mut guard = lock_unpoisoned(&mutex);
            assert_eq!(*guard, 42);
            *guard = 43;
        }
        assert_eq!(*lock_unpoisoned(&mutex), 43);

        let rwlock = Arc::new(RwLock::new(100u32));
        let rwlock_clone = Arc::clone(&rwlock);
        let _ = thread::spawn(move || {
            let mut guard = rwlock_clone.write().unwrap();
            *guard = 200;
            panic!("poison rwlock");
        })
        .join();
        assert!(rwlock.is_poisoned());
        assert_eq!(*read_unpoisoned(&rwlock), 200);
        {
            let mut guard = write_unpoisoned(&rwlock);
            assert_eq!(*guard, 200);
            *guard = 201;
        }
        assert_eq!(*read_unpoisoned(&rwlock), 201);
    }

    #[test]
    fn helpers_accept_unsized_trait_objects() {
        let mutex: Arc<Mutex<dyn std::fmt::Display + Send>> = Arc::new(Mutex::new("hello"));
        assert_eq!(lock_unpoisoned(mutex.as_ref()).to_string(), "hello");

        let rwlock: Arc<RwLock<dyn std::fmt::Display + Send + Sync>> =
            Arc::new(RwLock::new("world"));
        assert_eq!(read_unpoisoned(rwlock.as_ref()).to_string(), "world");
        assert_eq!(write_unpoisoned(rwlock.as_ref()).to_string(), "world");
    }
}
