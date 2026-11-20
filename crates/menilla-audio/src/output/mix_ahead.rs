//! Benilla's native output split: render ahead into a bounded ring so the
//! device callback only copies PCM on its deadline.
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle, Thread},
};

use kira::backend::Renderer;
use rtrb::{Consumer, RingBuffer};

use crate::AudioError;

// Benilla budgets the mix lead plus one nominal device wake, so a callback
// does not immediately consume part of the configured protection.
const DEVICE_CALLBACK_RESERVE_FRAMES: usize = 512;

pub(super) struct Worker {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

pub(super) struct Reader {
    consumer: Consumer<f32>,
    worker: Thread,
}

impl Reader {
    /// Return the number of samples replaced with silence on an underrun.
    pub(super) fn copy_into<T: cpal::Sample + cpal::FromSample<f32>>(
        &mut self,
        samples: &mut [T],
    ) -> usize {
        let missing = copy_output(&mut self.consumer, samples);
        self.worker.unpark();
        missing
    }
}

fn copy_output<T: cpal::Sample + cpal::FromSample<f32>>(
    consumer: &mut Consumer<f32>,
    samples: &mut [T],
) -> usize {
    let ready = consumer.slots().min(samples.len());
    // This is the sole consumer. The producer can only add samples here.
    let chunk = consumer.read_chunk(ready).expect("available PCM");
    let (first, second) = chunk.as_slices();
    for (destination, &source) in samples[..ready].iter_mut().zip(first.iter().chain(second)) {
        *destination = T::from_sample(source);
    }
    chunk.commit_all();
    samples[ready..].fill(T::from_sample(0.0));
    samples.len() - ready
}

pub(super) fn start(
    mut renderer: Renderer,
    channels: u16,
    block_frames: usize,
    sample_rate: u32,
    mix_ahead_ms: u32,
) -> Result<(Worker, Reader), AudioError> {
    let frame_samples = usize::from(channels);
    if frame_samples == 0 {
        return Err(AudioError::Device("output has no channels".into()));
    }
    let block_samples = block_frames * frame_samples;
    let ahead_frames = (sample_rate as usize * mix_ahead_ms as usize).div_ceil(1000);
    let capacity =
        (ahead_frames + DEVICE_CALLBACK_RESERVE_FRAMES).div_ceil(block_frames) * block_samples;
    let (mut producer, consumer) = RingBuffer::new(capacity);
    // The mixer has no voices when the device opens. Prime its lead so an
    // immediate device callback doesn't race the mix thread's startup.
    producer
        .push_entire_slice(&vec![0.0; capacity])
        .expect("empty PCM ring");
    let mut block = vec![0.0; block_samples];
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let thread = thread::Builder::new()
        .name("menilla-audio-mix".into())
        .spawn(move || {
            #[cfg(windows)]
            let _realtime = mmcss::Task::join();
            while !worker_stop.load(Ordering::Acquire) {
                if producer.slots() < block.len() {
                    thread::park();
                    continue;
                }
                renderer.on_start_processing();
                renderer.process(&mut block, channels);
                // The consumer can only free space after the check above.
                producer.push_entire_slice(&block).expect("free PCM block");
            }
        })
        .map_err(|error| AudioError::Device(format!("creating the audio mix thread: {error}")))?;
    let reader = Reader {
        consumer,
        worker: thread.thread().clone(),
    };
    Ok((
        Worker {
            stop,
            thread: Some(thread),
        },
        reader,
    ))
}

#[cfg(windows)]
mod mmcss {
    use std::{ffi::c_void, ptr::NonNull};

    #[link(name = "avrt")]
    unsafe extern "system" {
        fn AvSetMmThreadCharacteristicsW(task: *const u16, index: *mut u32) -> *mut c_void;
        fn AvSetMmThreadPriority(handle: *mut c_void, priority: i32) -> i32;
        fn AvRevertMmThreadCharacteristics(handle: *mut c_void) -> i32;
    }

    pub(super) struct Task(NonNull<c_void>);

    impl Task {
        pub(super) fn join() -> Option<Self> {
            let name: Vec<u16> = "Pro Audio"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut index = 0;
            // SAFETY: the task name is NUL-terminated, and index is an out-parameter.
            let handle =
                NonNull::new(unsafe { AvSetMmThreadCharacteristicsW(name.as_ptr(), &mut index) })?;
            // SAFETY: this is the live registration. Failure leaves it at the task's priority.
            unsafe { AvSetMmThreadPriority(handle.as_ptr(), 2) }; // AVRT_PRIORITY_CRITICAL
            Some(Self(handle))
        }
    }

    impl Drop for Task {
        fn drop(&mut self) {
            // SAFETY: the same worker thread reverts its live registration once.
            unsafe { AvRevertMmThreadCharacteristics(self.0.as_ptr()) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_pcm_covers_a_mix_stall_then_only_silences_missing_frames() {
        let (mut producer, mut consumer) = RingBuffer::new(48 * 50 * 2);
        let mut expected = vec![0.0; 48 * 50 * 2];
        for (i, frame) in expected.chunks_exact_mut(2).enumerate() {
            frame.copy_from_slice(&[i as f32 / 2400.0, -0.5]);
        }
        producer.push_entire_slice(&expected).unwrap();
        let mut first_callback = vec![0.0f32; 48 * 30 * 2];
        assert_eq!(copy_output(&mut consumer, &mut first_callback), 0);
        assert_eq!(first_callback, expected[..first_callback.len()]);

        let mut second_callback = vec![1.0f32; 48 * 25 * 2];
        let missing = copy_output(&mut consumer, &mut second_callback);
        assert_eq!(missing / 2, 48 * 5);
        let (copied, silence) = second_callback.split_at(second_callback.len() - missing);
        assert_eq!(copied, &expected[first_callback.len()..]);
        assert!(silence.iter().all(|&sample| sample == 0.0));

        producer.push_entire_slice(&[0.25, -0.5]).unwrap();
        let mut resumed = [0.0f32; 2];
        assert_eq!(copy_output(&mut consumer, &mut resumed), 0);
        assert_eq!(resumed, [0.25, -0.5]);
    }
}
