use std::hash::{BuildHasher, RandomState};
use std::sync::LazyLock;

use anyhow::Result;
use chirpstack_api::gw::{UplinkFrame, UplinkFrameSet};
use lrwn::{FType, MHDR, region::CommonName};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{error, info};

use crate::{config, uplink};

type Report = (CommonName, String, UplinkFrame);
type Collection = JoinHandle<Result<Uplink>>;
type Uplink = (CommonName, String, UplinkFrameSet);
const QUEUE_SIZE: usize = 128;

static WORKERS: LazyLock<Vec<mpsc::Sender<Report>>> = LazyLock::new(|| {
    let count = config::get().network.uplink_workers;
    if count > 0 {
        info!(count, "Starting uplink workers");
    }
    (0..count)
        .map(|_| {
            let worker = start_worker(|(region, id, frame)| async move {
                if let Err(e) = uplink::process_uplink(region, &id, frame).await {
                    error!(error = ?e, "Uplink processing failed");
                }
            });
            start_registration(worker)
        })
        .collect()
});

fn start_registration(worker: mpsc::Sender<Collection>) -> mpsc::Sender<Report> {
    let (tx, mut rx) = mpsc::channel::<Report>(1);
    tokio::spawn(async move {
        while let Some((region, id, frame)) = rx.recv().await {
            // Apply backpressure before opening a collection window. Once the
            // lock is taken, keep registering gateway reports without waiting
            // to enqueue the collection task for this frame.
            let Ok(slot) = worker.reserve().await else {
                error!("Uplink worker stopped");
                break;
            };
            // Register in arrival order so a later copy cannot win the lock
            // and move this frame behind another frame from the same device.
            match uplink::register_uplink(&id, frame).await {
                Ok(Some(pending)) => {
                    // Collect on deadline even if processing is still busy.
                    slot.send(tokio::spawn(async move {
                        Ok((region, id, pending.collect().await?))
                    }));
                }
                Ok(None) => (),
                Err(e) => error!(error = ?e, "Uplink registration failed"),
            }
        }
    });
    tx
}

fn start_worker<F>(handle: impl Fn(Uplink) -> F + Send + 'static) -> mpsc::Sender<Collection>
where
    F: Future<Output = ()> + Send + 'static,
{
    let (tx, mut rx) = mpsc::channel::<Collection>(QUEUE_SIZE);
    tokio::spawn(async move {
        while let Some(task) = rx.recv().await {
            // Await the handles in registration order, not completion order.
            match task.await {
                Ok(Ok(item)) => {
                    if let Err(e) = tokio::spawn(handle(item)).await {
                        error!(error = %e, "Uplink task failed");
                    }
                }
                Ok(Err(e)) => error!(error = ?e, "Uplink collection failed"),
                Err(e) => error!(error = %e, "Uplink collection task failed"),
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
        let item = |id| {
            tokio::spawn(async move { Ok((CommonName::EU868, id, UplinkFrameSet::default())) })
        };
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

    #[tokio::test]
    async fn interleaved_gateways_share_the_first_collection_slot() {
        let _guard = crate::test::prepare().await;
        let (tx, mut slots) = mpsc::channel(4);
        // Start with a saturated worker. Neither frame should spend its
        // collection window waiting for the first available queue slot.
        let mut blockers = Vec::new();
        for _ in 0..4 {
            blockers.push(tx.clone().reserve_owned().await.unwrap());
        }
        let input = start_registration(tx);
        for (counter, gateway) in [(1, "a"), (2, "a"), (1, "b"), (2, "b")] {
            let frame = UplinkFrame {
                phy_payload: vec![0x40, 4, 3, 2, 1, 0, counter, 0, 0, 0, 0, 0],
                tx_info: Some(Default::default()),
                rx_info: Some(chirpstack_api::gw::UplinkRxInfo {
                    gateway_id: gateway.into(),
                    ..Default::default()
                }),
                ..Default::default()
            };
            input
                .send((CommonName::EU868, "eu868".into(), frame))
                .await
                .unwrap();
            if counter == 1 && gateway == "a" {
                tokio::time::sleep(config::get().network.deduplication_delay * 2).await;
                blockers.clear();
            }
        }
        drop(input);
        for counter in [1, 2] {
            let (_, _, set) = slots.recv().await.unwrap().await.unwrap().unwrap();
            assert_eq!(counter, set.phy_payload[6]);
            let mut ids: Vec<_> = set.rx_info.iter().map(|r| r.gateway_id.as_str()).collect();
            ids.sort();
            assert_eq!(ids, ["a", "b"]);
        }
        assert!(slots.recv().await.is_none());
    }

    #[tokio::test]
    async fn full_mqtt_request_channel_does_not_block_downlinks() {
        use super::super::{AsyncClient, MqttOptions, QoS, publish_downlink};
        use std::time::Duration;
        let (client, _event_loop) =
            AsyncClient::new(MqttOptions::new("test", "localhost", 1883), 1);
        let send = || publish_downlink(&client, "gw/down".into(), QoS::AtLeastOnce, vec![1], true);
        send().await.unwrap();
        let err = tokio::time::timeout(Duration::from_secs(1), send())
            .await
            .expect("blocked waiting for the MQTT poll loop")
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("Could not enqueue gateway downlink")
        );
    }
}
