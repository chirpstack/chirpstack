use std::hash::{BuildHasher, RandomState};
use std::sync::LazyLock;

use anyhow::Result;
use chirpstack_api::gw::UplinkFrame;
use lrwn::{FType, MHDR, region::CommonName};
use tokio::sync::mpsc;
use tracing::{error, info};

use crate::{config, uplink};

type Uplink = (CommonName, String, UplinkFrame);
const QUEUE_SIZE: usize = 128;

static WORKERS: LazyLock<Vec<mpsc::Sender<Uplink>>> = LazyLock::new(|| {
    let count = config::get().network.uplink_workers;
    if count > 0 {
        info!(count, "Starting uplink workers");
    }
    (0..count)
        .map(|_| start_worker(|(region, id, frame)| uplink::deduplicate_uplink(region, id, frame)))
        .collect()
});

fn start_worker<F>(handle: impl Fn(Uplink) -> F + Send + 'static) -> mpsc::Sender<Uplink>
where
    F: Future<Output = ()> + Send + 'static,
{
    let (tx, mut rx) = mpsc::channel(QUEUE_SIZE);
    tokio::spawn(async move {
        while let Some(item) = rx.recv().await {
            // Isolate panics in individual uplinks without losing the worker.
            if let Err(e) = tokio::spawn(handle(item)).await {
                error!(error = %e, "Uplink task failed");
            }
        }
    });
    tx
}

fn worker_index(phy: &[u8], count: usize) -> Option<usize> {
    static HASH: LazyLock<RandomState> = LazyLock::new(RandomState::new);
    // Minimum data frame: MHDR, FHDR (including DevAddr), MIC.
    if count == 0 || phy.len() < 12 {
        return None;
    }
    match MHDR::from_le_bytes([phy[0]]).ok()?.f_type {
        FType::UnconfirmedDataUp | FType::ConfirmedDataUp => {
            Some(HASH.hash_one(&phy[1..5]) as usize % count)
        }
        _ => None,
    }
}

pub(super) async fn dispatch(region: CommonName, id: String, frame: UplinkFrame) -> Result<()> {
    // Enqueue in the MQTT poll loop before spawning any per-frame work.
    if let Some(i) = worker_index(&frame.phy_payload, WORKERS.len()) {
        WORKERS[i]
            .send((region, id, frame))
            .await
            .map_err(|_| anyhow!("Uplink worker stopped"))?;
    } else {
        tokio::spawn(uplink::deduplicate_uplink(region, id, frame));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::sync::Notify;

    #[test]
    fn workers_are_opt_in() {
        let defaults: config::Network = toml::from_str("").unwrap();
        assert_eq!(0, defaults.uplink_workers);
        let enabled: config::Network = toml::from_str("uplink_workers = 16").unwrap();
        assert_eq!(16, enabled.uplink_workers);
    }

    #[test]
    fn route_only_data_uplinks_and_ignore_frame_counter() {
        let mut frame = [0x40, 4, 3, 2, 1, 0, 1, 0, 0, 0, 0, 0];
        assert_eq!(None, worker_index(&frame, 0));
        assert_eq!(Some(0), worker_index(&frame, 1));
        let index = worker_index(&frame, 16).unwrap();
        assert!(index < 16);
        frame[0] = 0x80;
        frame[6] = 2;
        assert_eq!(Some(index), worker_index(&frame, 16));
        for len in 0..12 {
            assert_eq!(None, worker_index(&frame[..len], 16));
        }
        for header in [0x00, 0x20, 0x60, 0xa0, 0xc0, 0xe0] {
            assert_eq!(None, worker_index(&[header; 23], 16));
        }
    }

    #[tokio::test]
    async fn blocked_uplink_keeps_later_frames_in_order() {
        let release = Arc::new(Notify::new());
        let (started, mut events) = mpsc::unbounded_channel();
        let worker = start_worker({
            let release = release.clone();
            move |(_, id, _)| {
                let release = release.clone();
                let started = started.clone();
                async move {
                    let first = id == "first";
                    started.send(id).unwrap();
                    if first {
                        release.notified().await;
                    }
                }
            }
        });
        let item = |id| (CommonName::EU868, id, UplinkFrame::default());
        worker.send(item("first".into())).await.unwrap();
        assert_eq!("first", events.recv().await.unwrap());
        for i in 0..QUEUE_SIZE {
            worker.try_send(item(i.to_string())).unwrap();
        }
        tokio::task::yield_now().await;
        assert!(events.is_empty());
        assert_eq!(0, worker.capacity());
        release.notify_one();
        for i in 0..QUEUE_SIZE {
            assert_eq!(i.to_string(), events.recv().await.unwrap());
        }
    }
}
