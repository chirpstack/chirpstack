use std::collections::HashMap;
use std::convert::{TryFrom, TryInto};
use std::io::Cursor;
use std::str::FromStr;
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Context, Result};
use prometheus_client::encoding::EncodeLabelSet;
use prometheus_client::metrics::counter::Counter;
use prometheus_client::metrics::family::Family;
use prost::Message;
use tracing::{Instrument, Level, debug, error, info, span, trace, warn};
use uuid::Uuid;

use crate::config;
use crate::helpers::errors::PrintFullError;
use crate::monitoring::prometheus;
use crate::storage::{
    device, device_profile, error::Error as StorageError, gateway, get_async_redis_conn, redis_key,
};
use crate::stream;
use chirpstack_api::{common, gw, stream as stream_pb};
use lrwn::region::CommonName;
use lrwn::{EUI64, FType, ForwardUplinkReq, PhyPayload};

mod data;
mod data_fns;
pub mod data_sns;
pub mod error;
pub mod helpers;
pub mod join;
pub mod join_fns;
pub mod join_sns;
pub mod mesh;
pub mod stats;

#[derive(Clone, Hash, PartialEq, Eq, EncodeLabelSet, Debug)]
struct UplinkLabels {
    f_type: String,
}

static UPLINK_COUNTER: LazyLock<Family<UplinkLabels, Counter>> = LazyLock::new(|| {
    let counter = Family::<UplinkLabels, Counter>::default();
    prometheus::register(
        "uplink_count",
        "Number of received uplinks (after deduplication)",
        counter.clone(),
    );
    counter
});
static DEDUPLICATE_LOCKED_COUNTER: LazyLock<Counter> = LazyLock::new(|| {
    let counter = Counter::default();
    prometheus::register(
        "deduplicate_locked_count",
        "Number of times the deduplication function was called and the deduplication was already locked",
        counter.clone(),
    );
    counter
});
static DEDUPLICATE_NO_LOCK_COUNTER: LazyLock<Counter> = LazyLock::new(|| {
    let counter = Counter::default();
    prometheus::register(
        "deduplicate_no_lock_count",
        "Number of times the deduplication function was called and it was not yet locked",
        counter.clone(),
    );
    counter
});

#[derive(Clone)]
pub struct RelayContext {
    pub req: ForwardUplinkReq,
    pub device: device::Device,
    pub device_profile: device_profile::DeviceProfile,
    pub must_ack: bool,
    pub must_send_downlink: bool,
}

#[derive(Clone)]
pub struct UplinkFrameSet {
    pub uplink_set_id: Uuid,
    pub dr: u8,
    pub ch: usize,
    pub phy_payload: PhyPayload,
    pub tx_info: gw::UplinkTxInfo,
    pub rx_info_set: Vec<gw::UplinkRxInfo>,
    pub gateway_private_up_map: HashMap<EUI64, bool>,
    pub gateway_private_down_map: HashMap<EUI64, bool>,
    pub gateway_tenant_id_map: HashMap<EUI64, Uuid>,
    pub gateway_downlink_priority_map: HashMap<EUI64, u32>,
    pub region_common_name: CommonName,
    pub region_config_id: String,
    pub roaming_meta_data: Option<RoamingMetaData>,
}

impl TryFrom<&UplinkFrameSet> for stream_pb::UplinkFrameLog {
    type Error = anyhow::Error;

    fn try_from(
        ufs: &UplinkFrameSet,
    ) -> std::result::Result<stream_pb::UplinkFrameLog, Self::Error> {
        let mut ufl = stream_pb::UplinkFrameLog {
            phy_payload: ufs.phy_payload.to_vec()?,
            tx_info: Some(ufs.tx_info.clone()),
            rx_info: ufs.rx_info_set.clone(),
            f_type: match ufs.phy_payload.mhdr.f_type {
                lrwn::FType::JoinRequest => common::FType::JoinRequest,
                lrwn::FType::RejoinRequest => common::FType::RejoinRequest,
                lrwn::FType::UnconfirmedDataUp => common::FType::UnconfirmedDataUp,
                lrwn::FType::ConfirmedDataUp => common::FType::ConfirmedDataUp,
                lrwn::FType::Proprietary => common::FType::Proprietary,
                _ => {
                    return Err(anyhow!(
                        "Unexpected f_type: {}",
                        ufs.phy_payload.mhdr.f_type
                    ));
                }
            }
            .into(),
            dev_addr: match &ufs.phy_payload.payload {
                lrwn::Payload::MACPayload(v) => v.fhdr.devaddr.to_string(),
                _ => "".to_string(),
            },
            dev_eui: match &ufs.phy_payload.payload {
                lrwn::Payload::JoinRequest(v) => v.dev_eui.to_string(),
                _ => "".to_string(),
            },
            time: None, // is set below
            plaintext_f_opts: false,
            plaintext_frm_payload: false,
        };

        ufl.time = Some(helpers::get_rx_timestamp_chrono(&ufl.rx_info).into());

        Ok(ufl)
    }
}

#[derive(Clone)]
pub struct RoamingMetaData {
    pub base_payload: backend::BasePayload,
    pub ul_meta_data: backend::ULMetaData,
}

pub async fn deduplicate_uplink(
    region_common_name: CommonName,
    region_config_id: String,
    event: gw::UplinkFrame,
) {
    if let Err(e) = _deduplicate_uplink(region_common_name, &region_config_id, event).await {
        error!(error = %e.full(), "Deduplication error");
    }
}

async fn _deduplicate_uplink(
    region_common_name: CommonName,
    region_config_id: &str,
    event: gw::UplinkFrame,
) -> Result<()> {
    if let Some(pending) = register_uplink(region_config_id, event).await? {
        process_uplink(
            region_common_name,
            region_config_id,
            pending.collect().await?,
        )
        .await?;
    }
    Ok(())
}

pub(crate) struct PendingUplink {
    key: String,
    deadline: tokio::time::Instant,
}

impl PendingUplink {
    pub(crate) async fn collect(self) -> Result<gw::UplinkFrameSet> {
        trace!(
            key = self.key.as_str(),
            "Waiting for more uplink events to receive"
        );
        tokio::time::sleep_until(self.deadline).await;
        trace!(key = self.key.as_str(), "Collecting received uplink events");
        deduplicate_collect(&self.key).await
    }
}

// Only the first report owns the collection window. Other gateways still
// contribute their reception metadata to the same set.
pub(crate) async fn register_uplink(
    region_config_id: &str,
    event: gw::UplinkFrame,
) -> Result<Option<PendingUplink>> {
    let phy_str = hex::encode(&event.phy_payload);
    let tx_info_str = match &event.tx_info {
        Some(tx_info) => hex::encode(tx_info.encode_to_vec()),
        None => "".to_string(),
    };

    let key = redis_key(format!(
        "up:collect:{{{}:{}:{}}}",
        region_config_id, tx_info_str, phy_str
    ));
    let lock_key = redis_key(format!(
        "up:collect:{{{}:{}:{}}}:lock",
        region_config_id, tx_info_str, phy_str
    ));

    let dedup_delay = config::get().network.deduplication_delay;
    let mut dedup_ttl = dedup_delay * 2;
    if dedup_ttl < Duration::from_millis(200) {
        dedup_ttl = Duration::from_millis(200);
    }

    trace!(
        key = key.as_str(),
        "Adding uplink event to deduplication set and getting lock"
    );
    let locked = deduplicate_put(&key, &lock_key, dedup_ttl, &event).await?;
    if locked {
        trace!(
            lock_key = lock_key.as_str(),
            "Deduplication is already locked by an other process"
        );

        DEDUPLICATE_LOCKED_COUNTER.inc();

        return Ok(None);
    }

    DEDUPLICATE_NO_LOCK_COUNTER.inc();

    Ok(Some(PendingUplink {
        key,
        deadline: tokio::time::Instant::now() + dedup_delay,
    }))
}

pub(crate) async fn process_uplink(
    region_common_name: CommonName,
    region_config_id: &str,
    uplink: gw::UplinkFrameSet,
) -> Result<()> {
    let deduplication_id = Uuid::new_v4();
    let span = span!(Level::INFO, "up", deduplication_id = %deduplication_id);
    handle_uplink(
        region_common_name,
        region_config_id,
        deduplication_id,
        uplink,
    )
    .instrument(span)
    .await?;

    Ok(())
}

async fn deduplicate_put(
    collect_key: &str,
    lock_key: &str,
    ttl: Duration,
    event: &gw::UplinkFrame,
) -> Result<bool> {
    let event_b = event.encode_to_vec();

    let (lock_set,): (bool,) = redis::pipe()
        .atomic()
        .cmd("SADD")
        .arg(collect_key)
        .arg(event_b)
        .ignore()
        .cmd("PEXPIRE")
        .arg(collect_key)
        .arg(ttl.as_millis() as usize)
        .ignore()
        .cmd("SET")
        .arg(lock_key)
        .arg("lock")
        .arg("PX")
        .arg(ttl.as_millis() as usize)
        .arg("NX")
        .query_async(&mut get_async_redis_conn().await?)
        .await
        .context("Deduplication put and get lock")?;

    // We get true if we were able to set the lock, thus true == not yet locked.
    Ok(!lock_set)
}

async fn deduplicate_collect(key: &str) -> Result<gw::UplinkFrameSet> {
    let items_b: Vec<Vec<u8>> = {
        redis::cmd("SMEMBERS")
            .arg(key)
            .query_async(&mut get_async_redis_conn().await?)
            .await
            .context("Deduplication collect")?
    };

    if items_b.is_empty() {
        return Err(anyhow!("Zero items in collect set"));
    }

    let mut pl = gw::UplinkFrameSet {
        ..Default::default()
    };

    for b in items_b {
        let event = gw::UplinkFrame::decode(&mut Cursor::new(b)).context("Decode UplinkFrame")?;

        if event.tx_info.is_none() {
            warn!("tx_info of uplink event is empty, skipping");
            continue;
        }
        if event.rx_info.is_none() {
            warn!("rx_info of uplink event is empty, skipping");
            continue;
        }

        pl.tx_info = event.tx_info;
        pl.rx_info.push(event.rx_info.unwrap());
        pl.phy_payload = event.phy_payload;
    }

    Ok(pl)
}

pub async fn handle_uplink(
    region_common_name: CommonName,
    region_config_id: &str,
    deduplication_id: Uuid,
    uplink: gw::UplinkFrameSet,
) -> Result<()> {
    let mut uplink = UplinkFrameSet {
        uplink_set_id: deduplication_id,
        region_common_name,
        region_config_id: region_config_id.to_string(),
        dr: 0,
        ch: 0,
        phy_payload: PhyPayload::from_slice(&uplink.phy_payload)?,
        tx_info: uplink.tx_info.context("tx_info must not be None")?,
        rx_info_set: uplink.rx_info,
        gateway_private_up_map: HashMap::new(),
        gateway_private_down_map: HashMap::new(),
        gateway_tenant_id_map: HashMap::new(),
        gateway_downlink_priority_map: HashMap::new(),
        roaming_meta_data: None,
    };

    UPLINK_COUNTER
        .get_or_create(&UplinkLabels {
            f_type: uplink.phy_payload.mhdr.f_type.to_string(),
        })
        .inc();

    uplink.dr = helpers::get_uplink_dr(&uplink.region_config_id, &uplink.tx_info)?;
    uplink.ch = helpers::get_uplink_ch(
        &uplink.region_config_id,
        uplink.tx_info.frequency,
        uplink.dr,
    )?;

    info!(
        f_type = %uplink.phy_payload.mhdr.f_type,
        "Uplink received"
    );

    debug!("Updating gateway meta-data for uplink frame-set");
    update_gateway_metadata(&mut uplink)
        .await
        .context("Update gateway meta-data")?;

    debug!("Logging uplink frame to Redis Stream");
    let ufl: stream_pb::UplinkFrameLog = (&uplink).try_into()?;
    stream::frame::log_uplink_for_gateways(&ufl)
        .await
        .context("Log uplink for gateways")?;

    match uplink.phy_payload.mhdr.f_type {
        FType::JoinRequest => join::JoinRequest::handle(uplink).await,
        FType::UnconfirmedDataUp | FType::ConfirmedDataUp => data::Data::handle(uplink).await,
        _ => {
            return Err(anyhow!(
                "Unexpected f_type: {}",
                uplink.phy_payload.mhdr.f_type
            ));
        }
    }

    Ok(())
}

async fn update_gateway_metadata(ufs: &mut UplinkFrameSet) -> Result<()> {
    let conf = config::get();
    for rx_info in &mut ufs.rx_info_set {
        let gw_id = EUI64::from_str(&rx_info.gateway_id).context("Gateway ID")?;
        let gw_meta = match gateway::get_meta(&gw_id).await {
            Ok(v) => v,
            Err(e) => {
                if conf.gateway.allow_unknown_gateways
                    && let StorageError::NotFound(_) = e
                {
                    ufs.gateway_private_up_map.insert(gw_id, false);
                    ufs.gateway_private_down_map.insert(gw_id, false);
                    ufs.gateway_downlink_priority_map
                        .insert(gw_id, conf.gateway.unknown_gateway_downlink_priority);
                    continue;
                }

                error!(
                    gateway_id = %gw_id,
                    error = %e.full(),
                    "Getting gateway meta-data failed"
                );
                continue;
            }
        };

        // Do not overwrite the location if it is already set. In case of a 'virtual' it is
        // possible that the location is already set in the RxInfo. Overwriting this with the
        // location of the 'virtual' gateway would mean we will get the wrong location.
        if rx_info.location.is_none() {
            rx_info.location = Some(common::Location {
                latitude: gw_meta.latitude,
                longitude: gw_meta.longitude,
                altitude: gw_meta.altitude as f64,
                ..Default::default()
            });
        }

        ufs.gateway_private_up_map
            .insert(gw_id, gw_meta.is_private_up);
        ufs.gateway_private_down_map
            .insert(gw_id, gw_meta.is_private_down);
        ufs.gateway_tenant_id_map
            .insert(gw_id, gw_meta.tenant_id.into());
        ufs.gateway_downlink_priority_map
            .insert(gw_id, gw_meta.downlink_priority as u32);
    }

    Ok(())
}

fn filter_rx_info_by_tenant_id(tenant_id: Uuid, uplink: &mut UplinkFrameSet) -> Result<()> {
    let force_gws_private = config::get_force_gws_private(&uplink.region_config_id)?;
    let mut rx_info_set: Vec<gw::UplinkRxInfo> = Vec::new();

    for rx_info in &uplink.rx_info_set {
        let gateway_id = EUI64::from_str(&rx_info.gateway_id).context("Gateway ID")?;

        if !(uplink
            .gateway_private_up_map
            .get(&gateway_id)
            .cloned()
            .unwrap_or(true)
            || force_gws_private)
            || uplink
                .gateway_tenant_id_map
                .get(&gateway_id)
                .cloned()
                .unwrap_or_else(Uuid::new_v4)
                == tenant_id
        {
            rx_info_set.push(rx_info.clone());
        }
    }

    uplink.rx_info_set = rx_info_set;
    if uplink.rx_info_set.is_empty() {
        return Err(anyhow!("RxInfo set is empty after applying filters"));
    }

    Ok(())
}

fn filter_rx_info_by_public_only(uplink: &mut UplinkFrameSet) -> Result<()> {
    let mut rx_info_set: Vec<gw::UplinkRxInfo> = Vec::new();

    for rx_info in &uplink.rx_info_set {
        let gateway_id = EUI64::from_str(&rx_info.gateway_id).context("Gateway ID")?;
        if !(*uplink
            .gateway_private_up_map
            .get(&gateway_id)
            .ok_or_else(|| anyhow!("gateway_id missing in gateway_private_up_map"))?)
        {
            rx_info_set.push(rx_info.clone());
        }
    }

    uplink.rx_info_set = rx_info_set;
    if uplink.rx_info_set.is_empty() {
        return Err(anyhow!("rx_info_set is empty"));
    }

    Ok(())
}

#[cfg(test)]
mod test {
    use super::*;
    use chrono::{DateTime, Utc};

    fn uplink_frame_set(rx_info_set: Vec<gw::UplinkRxInfo>) -> UplinkFrameSet {
        UplinkFrameSet {
            uplink_set_id: Uuid::new_v4(),
            dr: 0,
            ch: 0,
            phy_payload: PhyPayload {
                mhdr: lrwn::MHDR {
                    f_type: FType::UnconfirmedDataUp,
                    major: lrwn::Major::LoRaWANR1,
                },
                payload: lrwn::Payload::MACPayload(lrwn::MACPayload {
                    fhdr: Default::default(),
                    f_port: None,
                    frm_payload: None,
                }),
                mic: Some([1, 2, 3, 4]),
            },
            tx_info: Default::default(),
            rx_info_set,
            gateway_private_up_map: HashMap::new(),
            gateway_private_down_map: HashMap::new(),
            gateway_tenant_id_map: HashMap::new(),
            gateway_downlink_priority_map: HashMap::new(),
            region_common_name: CommonName::EU868,
            region_config_id: "eu868".into(),
            roaming_meta_data: None,
        }
    }

    fn frame_log_time(rx_info_set: Vec<gw::UplinkRxInfo>) -> DateTime<Utc> {
        let ufl: stream_pb::UplinkFrameLog = (&uplink_frame_set(rx_info_set)).try_into().unwrap();
        ufl.time.unwrap().try_into().unwrap()
    }

    #[test]
    fn test_uplink_frame_log_time_gw_time() {
        let now = Utc::now();
        let rx_info = gw::UplinkRxInfo {
            gw_time: Some(now.try_into().unwrap()),
            ..Default::default()
        };

        assert_eq!(now, frame_log_time(vec![rx_info]));
    }

    #[test]
    fn test_uplink_frame_log_time_gw_time_drift() {
        let gw_time = Utc::now() - chrono::Duration::days(365);
        let rx_info = gw::UplinkRxInfo {
            gw_time: Some(gw_time.try_into().unwrap()),
            ..Default::default()
        };

        let before = Utc::now();
        let time = frame_log_time(vec![rx_info]);
        assert!(time >= before && time <= Utc::now());
    }
}
