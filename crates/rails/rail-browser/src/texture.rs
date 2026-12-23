//! Synchronous CEF-to-renderer handoff. No borrowed buffer can cross a pump tick.
use cef::AcceleratedPaintInfo;
use std::{
    any::Any,
    os::fd::{AsRawFd, BorrowedFd},
    sync::Arc,
};

pub trait Sink: Any {
    fn submit(&mut self, source: Result<Source<'_>, &'static str>, popup: bool);
    fn invalidate(&mut self, popup: bool);
}

pub struct Source<'a> {
    fd: BorrowedFd<'a>,
    stride: u32,
    pub size: (u32, u32),
}

impl<'a> Source<'a> {
    pub(crate) fn validate(info: Option<&'a AcceleratedPaintInfo>) -> Result<Self, &'static str> {
        let info = info.ok_or("metadata")?;
        let size = &info.extra.coded_size;
        let p = &info.planes[0];
        if info.format != cef::ColorType::BGRA_8888
            || info.plane_count != 1
            || info.modifier != 0
            || p.fd < 0
            || !super::gpu_probe::linear_plane(size.width, size.height, p.offset, p.stride, p.size)
        {
            return Err("layout");
        }
        Ok(Self {
            // SAFETY: only called with OnAcceleratedPaint's borrowed metadata.
            fd: unsafe { BorrowedFd::borrow_raw(p.fd) },
            stride: p.stride,
            size: (size.width as u32, size.height as u32),
        })
    }
}

unsafe extern "C" {
    fn render_copy(
        physical: u64,
        device: u64,
        queue: u64,
        family: u32,
        image: u64,
        fd: i32,
        width: u32,
        height: u32,
        stride: u32,
        marker: *mut u8,
        synthetic: bool,
    ) -> i32;
}

/// Copy one borrowed source, or clear to red for the synthetic fixture.
/// # Safety
/// Handles must be live, from the same locked Blade device. The destination
/// must be an exclusively held BGRA8 texture of exactly the specified size.
pub unsafe fn copy(
    source: Option<Source<'_>>,
    size: (u32, u32),
    handles: (u64, u64, u64, u32, u64),
    marker: Option<&mut [u8; 4]>,
) -> bool {
    let (physical, device, queue, family, image) = handles;
    if source.as_ref().is_some_and(|s| s.size != size) {
        return false;
    }
    let (fd, stride) = source
        .as_ref()
        .map_or((-1, 0), |s| (s.fd.as_raw_fd(), s.stride));
    // SAFETY: the queue is locked through fence completion. The optional marker is four bytes.
    unsafe {
        render_copy(
            physical,
            device,
            queue,
            family,
            image,
            fd,
            size.0,
            size.1,
            stride,
            marker.map_or(std::ptr::null_mut(), |bytes| bytes.as_mut_ptr()),
            source.is_none(),
        ) == 1
    }
}

/// Leases held by the latest image, replayed scenes or unfinished draws prevent reuse.
/// A resize retires old slots without removing outstanding leases from the budget.
pub struct Pool<T> {
    slots: Vec<((u32, u32), Arc<T>)>,
}
impl<T> Default for Pool<T> {
    fn default() -> Self {
        Self { slots: Vec::new() }
    }
}
impl<T> Pool<T> {
    pub const LIMIT: usize = 4;
    pub fn publish(
        &mut self,
        size: (u32, u32),
        create: impl FnOnce() -> Option<T>,
        write: impl FnOnce(&mut T) -> bool,
    ) -> Result<Option<Arc<T>>, &'static str> {
        if !(1..=4096).contains(&size.0) || !(1..=4096).contains(&size.1) {
            return Err("size");
        }
        self.slots
            .retain_mut(|(extent, image)| *extent == size || Arc::get_mut(image).is_none());
        let index = match self
            .slots
            .iter_mut()
            .position(|(extent, image)| *extent == size && Arc::get_mut(image).is_some())
        {
            Some(i) => i,
            None if self.slots.len() == Self::LIMIT => return Ok(None),
            None => {
                self.slots
                    .push((size, Arc::new(create().ok_or("allocation")?)));
                self.slots.len() - 1
            }
        };
        // Only this thread can publish. There is no asynchronous copy reply to reorder.
        let image = &mut self.slots[index].1;
        if !write(Arc::get_mut(image).expect("exclusive slot")) {
            self.slots.swap_remove(index);
            return Err("copy");
        }
        Ok(Some(image.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delayed_draws_and_resize_share_one_budget() {
        let mut pool = Pool::default();
        let mut frames: Vec<_> = (0..4)
            .map(|i| {
                pool.publish((80, 40), || Some(i), |_| true)
                    .unwrap()
                    .unwrap()
            })
            .collect();
        assert!(
            pool.publish((160, 80), || panic!(), |_| panic!())
                .unwrap()
                .is_none()
        );
        let replay = frames[1].clone();
        drop(frames.remove(1));
        assert!(
            pool.publish((80, 40), || panic!(), |_| panic!())
                .unwrap()
                .is_none()
        );
        drop(frames.remove(2));
        let resized = pool
            .publish((160, 80), || Some(9), |_| true)
            .unwrap()
            .unwrap();
        assert_eq!(*replay, 1);
        drop(replay);
        assert_eq!(
            *pool
                .publish((160, 80), || Some(10), |_| true)
                .unwrap()
                .unwrap(),
            10
        );
        let weak = Arc::downgrade(&resized);
        drop(pool);
        assert_eq!(*resized, 9);
        drop(resized);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn failed_copy_never_publishes_or_poisons_a_slot() {
        let mut pool = Pool::default();
        assert_eq!(pool.publish((1, 1), || Some(42), |_| false), Err("copy"));
        assert_eq!(pool.publish((1, 1), || None, |_| true), Err("allocation"));
        assert_eq!(pool.publish((4097, 1), || Some(1), |_| true), Err("size"));
        let first = pool.publish((1, 1), || Some(4), |_| true).unwrap().unwrap();
        drop(first);
        assert_eq!(
            *pool
                .publish((1, 1), || panic!(), |_| true)
                .unwrap()
                .unwrap(),
            4
        );
    }
}
