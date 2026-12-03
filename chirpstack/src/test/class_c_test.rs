use uuid::Uuid;

use super::assert;
use crate::storage::{
    application,
    device::{self, DeviceClass},
    device_profile, device_queue, fields, gateway, reset_redis, tenant,
};
use crate::{
    downlink,
    gateway::backend as gateway_backend,
    integration,
    test::{self, UplinkTest},
    uplink,
};
use chirpstack_api::{common, gw, integration as integration_pb, internal};
use lrwn::{DevAddr, EUI64};

struct DownlinkUplinkTest {
    name: String,
    dev_eui: EUI64,
    device_queue_items: Vec<device_queue::DeviceQueueItem>,
    device_session: Option<internal::DeviceSession>,
    assert: Vec<assert::Validator>,
}

#[tokio::test]
async fn test_uplink() {
    // TODO: implement changing from Class A -> C?
}

#[tokio::test]
async fn test_downlink_scheduler() {
    let _guard = test::prepare().await;

    let t = tenant::create(tenant::Tenant {
        name: "tenant".into(),
        can_have_gateways: true,
        ..Default::default()
    })
    .await
    .unwrap();

    let gw = gateway::create(gateway::Gateway {
        name: "gateway".into(),
        tenant_id: t.id,
        gateway_id: EUI64::from_be_bytes([1, 2, 3, 4, 5, 6, 7, 8]),
        ..Default::default()
    })
    .await
    .unwrap();

    let app = application::create(application::Application {
        name: "app".into(),
        tenant_id: t.id,
        ..Default::default()
    })
    .await
    .unwrap();

    let dp = device_profile::create(device_profile::DeviceProfile {
        name: "dp".into(),
        tenant_id: Some(t.id),
        region: lrwn::region::CommonName::EU868,
        mac_version: lrwn::region::MacVersion::LORAWAN_1_0_4,
        reg_params_revision: lrwn::region::Revision::RP002_1_0_3,
        supports_otaa: true,
        supports_class_c: true,
        ..Default::default()
    })
    .await
    .unwrap();

    let dev = device::create(device::Device {
        name: "device".into(),
        application_id: app.id,
        device_profile_id: dp.id,
        dev_eui: EUI64::from_be_bytes([2, 2, 3, 4, 5, 6, 7, 8]),
        enabled_class: DeviceClass::C,
        dev_addr: Some(DevAddr::from_be_bytes([1, 2, 3, 4])),
        f_cnt_up: 8,
        ..Default::default()
    })
    .await
    .unwrap();

    let ds = internal::DeviceSession {
        dev_addr: vec![1, 2, 3, 4],
        mac_version: common::MacVersion::Lorawan104.into(),
        f_nwk_s_int_key: vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
        s_nwk_s_int_key: vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
        nwk_s_enc_key: vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
        app_s_key: Some(common::KeyEnvelope {
            kek_label: "".into(),
            aes_key: vec![16, 15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1],
        }),
        n_f_cnt_down: 5,
        enabled_uplink_channel_indices: vec![0, 1, 2],
        rx2_frequency: 869525000,
        region_config_id: "eu868".into(),
        gateway_rx_info_history: vec![internal::GatewayRxInfoHistory {
            items: vec![internal::GatewayRxInfoHistoryItem {
                gateway_id: gw.gateway_id.to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        }],
        ..Default::default()
    };

    // set fcnt to 0
    let _ = device::partial_update(
        dev.dev_eui,
        &device::DeviceChangeset {
            f_cnt_up: Some(0),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    run_scheduler_test(&DownlinkUplinkTest {
        name: "device has not yet sent an uplink".into(),
        dev_eui: dev.dev_eui,
        device_queue_items: vec![device_queue::DeviceQueueItem {
            id: Uuid::nil().into(),
            dev_eui: dev.dev_eui,
            f_port: 10,
            data: vec![1, 2, 3],
            ..Default::default()
        }],
        device_session: Some(ds.clone()),
        assert: vec![assert::no_downlink_frame()],
    })
    .await;

    // remove the schedule run after + reset fcnt
    device::partial_update(
        dev.dev_eui,
        &device::DeviceChangeset {
            scheduler_run_after: Some(None),
            f_cnt_up: Some(dev.f_cnt_up),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    run_scheduler_test(&DownlinkUplinkTest {
        name: "unconfirmed data".into(),
        dev_eui: dev.dev_eui,
        device_queue_items: vec![device_queue::DeviceQueueItem {
            id: Uuid::nil().into(),
            dev_eui: dev.dev_eui,
            f_port: 10,
            data: vec![1, 2, 3],
            ..Default::default()
        }],
        device_session: Some(ds.clone()),
        assert: vec![
            assert::n_f_cnt_down(dev.dev_eui, 5),
            assert::downlink_frame(gw::DownlinkFrame {
                gateway_id: "0102030405060708".into(),
                items: vec![gw::DownlinkFrameItem {
                    phy_payload: vec![96, 4, 3, 2, 1, 128, 5, 0, 10, 115, 46, 73, 41, 113, 46, 49],
                    tx_info_legacy: None,
                    tx_info: Some(gw::DownlinkTxInfo {
                        frequency: 869525000,
                        power: 29,
                        modulation: Some(gw::Modulation {
                            parameters: Some(gw::modulation::Parameters::Lora(
                                gw::LoraModulationInfo {
                                    bandwidth: 125000,
                                    spreading_factor: 12,
                                    code_rate: gw::CodeRate::Cr45.into(),
                                    polarization_inversion: true,
                                    ..Default::default()
                                },
                            )),
                        }),
                        timing: Some(gw::Timing {
                            parameters: Some(gw::timing::Parameters::Immediately(
                                gw::ImmediatelyTimingInfo {},
                            )),
                        }),
                        ..Default::default()
                    }),
                }],
                ..Default::default()
            }),
        ],
    })
    .await;

    run_scheduler_test(&DownlinkUplinkTest {
        name: "scheduler_run_after has not yet expired".into(),
        dev_eui: dev.dev_eui,
        device_queue_items: vec![device_queue::DeviceQueueItem {
            id: Uuid::nil().into(),
            dev_eui: dev.dev_eui,
            f_port: 10,
            data: vec![1, 2, 3],
            ..Default::default()
        }],
        device_session: Some(ds.clone()),
        assert: vec![assert::no_downlink_frame()],
    })
    .await;

    // remove the schedule run after + reset fcnt
    device::partial_update(
        dev.dev_eui,
        &device::DeviceChangeset {
            scheduler_run_after: Some(None),
            f_cnt_up: Some(dev.f_cnt_up),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    run_scheduler_test(&DownlinkUplinkTest {
        name: "unconfirmed data".into(),
        dev_eui: dev.dev_eui,
        device_queue_items: vec![device_queue::DeviceQueueItem {
            id: Uuid::nil().into(),
            dev_eui: dev.dev_eui,
            f_port: 10,
            data: vec![1, 2, 3],
            confirmed: true,
            ..Default::default()
        }],
        device_session: Some(ds.clone()),
        assert: vec![
            assert::n_f_cnt_down(dev.dev_eui, 5),
            assert::downlink_frame(gw::DownlinkFrame {
                gateway_id: "0102030405060708".into(),
                items: vec![gw::DownlinkFrameItem {
                    phy_payload: vec![
                        160, 4, 3, 2, 1, 128, 5, 0, 10, 115, 46, 73, 138, 39, 53, 228,
                    ],
                    tx_info_legacy: None,
                    tx_info: Some(gw::DownlinkTxInfo {
                        frequency: 869525000,
                        power: 29,
                        modulation: Some(gw::Modulation {
                            parameters: Some(gw::modulation::Parameters::Lora(
                                gw::LoraModulationInfo {
                                    bandwidth: 125000,
                                    spreading_factor: 12,
                                    code_rate: gw::CodeRate::Cr45.into(),
                                    polarization_inversion: true,
                                    ..Default::default()
                                },
                            )),
                        }),
                        timing: Some(gw::Timing {
                            parameters: Some(gw::timing::Parameters::Immediately(
                                gw::ImmediatelyTimingInfo {},
                            )),
                        }),
                        ..Default::default()
                    }),
                }],
                ..Default::default()
            }),
        ],
    })
    .await;

    // remove the schedule run after + reset fcnt
    device::partial_update(
        dev.dev_eui,
        &device::DeviceChangeset {
            scheduler_run_after: Some(None),
            f_cnt_up: Some(dev.f_cnt_up),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    run_scheduler_test(&DownlinkUplinkTest {
        name: "unconfirmed data".into(),
        dev_eui: dev.dev_eui,
        device_queue_items: vec![device_queue::DeviceQueueItem {
            id: Uuid::nil().into(),
            dev_eui: dev.dev_eui,
            f_port: 10,
            data: vec![0; 300],
            ..Default::default()
        }],
        device_session: Some(ds.clone()),
        assert: vec![assert::no_downlink_frame()],
    })
    .await;
}

async fn run_scheduler_test(t: &DownlinkUplinkTest) {
    println!("> {}", t.name);

    reset_redis().await.unwrap();

    integration::set_mock().await;
    gateway_backend::set_backend("eu868", Box::new(gateway_backend::mock::Backend {})).await;

    integration::mock::reset().await;
    gateway_backend::mock::reset().await;
    device_queue::flush_for_dev_eui(&t.dev_eui).await.unwrap();
    device::partial_update(
        t.dev_eui,
        &device::DeviceChangeset {
            device_session: Some(
                t.device_session
                    .as_ref()
                    .map(fields::DeviceSession::from)
                    .clone(),
            ),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    for qi in &t.device_queue_items {
        let _ = device_queue::enqueue_item(qi.clone()).await.unwrap();
    }

    downlink::scheduler::schedule_device_queue_batch(1)
        .await
        .unwrap();

    for assert in &t.assert {
        assert().await;
    }
}

#[tokio::test]
async fn test_downlink_ack() {
    let _guard = test::prepare().await;

    let t = tenant::create(tenant::Tenant {
        name: "tenant".into(),
        can_have_gateways: true,
        ..Default::default()
    })
    .await
    .unwrap();

    let gw = gateway::create(gateway::Gateway {
        name: "gateway".into(),
        tenant_id: t.id,
        gateway_id: EUI64::from_be_bytes([1, 2, 3, 4, 5, 6, 7, 8]),
        ..Default::default()
    })
    .await
    .unwrap();

    let app = application::create(application::Application {
        name: "app".into(),
        tenant_id: t.id,
        ..Default::default()
    })
    .await
    .unwrap();

    let dp = device_profile::create(device_profile::DeviceProfile {
        name: "dp".into(),
        tenant_id: Some(t.id),
        region: lrwn::region::CommonName::EU868,
        mac_version: lrwn::region::MacVersion::LORAWAN_1_0_4,
        reg_params_revision: lrwn::region::Revision::RP002_1_0_3,
        supports_otaa: true,
        supports_class_c: true,
        ..Default::default()
    })
    .await
    .unwrap();

    let dev = device::create(device::Device {
        name: "device".into(),
        application_id: app.id,
        device_profile_id: dp.id,
        dev_eui: EUI64::from_be_bytes([2, 2, 3, 4, 5, 6, 7, 8]),
        enabled_class: DeviceClass::C,
        dev_addr: Some(DevAddr::from_be_bytes([1, 2, 3, 4])),
        f_cnt_up: 8,
        ..Default::default()
    })
    .await
    .unwrap();

    let rx_info = gw::UplinkRxInfo {
        gateway_id: gw.gateway_id.to_string(),
        location: Some(Default::default()),
        ..Default::default()
    };
    let mut tx_info = gw::UplinkTxInfo {
        frequency: 868100000,
        ..Default::default()
    };
    uplink::helpers::set_uplink_modulation("eu868", &mut tx_info, 0).unwrap();

    let ds = internal::DeviceSession {
        dev_addr: vec![1, 2, 3, 4],
        mac_version: common::MacVersion::Lorawan104.into(),
        f_nwk_s_int_key: vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
        s_nwk_s_int_key: vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
        nwk_s_enc_key: vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
        app_s_key: Some(common::KeyEnvelope {
            kek_label: "".into(),
            aes_key: vec![16, 15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1],
        }),
        n_f_cnt_down: 5,
        enabled_uplink_channel_indices: vec![0, 1, 2],
        rx2_frequency: 869525000,
        region_config_id: "eu868".into(),
        gateway_rx_info_history: vec![internal::GatewayRxInfoHistory {
            items: vec![internal::GatewayRxInfoHistoryItem {
                gateway_id: gw.gateway_id.to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        }],
        ..Default::default()
    };

    // set fcnt to 0
    let _ = device::partial_update(
        dev.dev_eui,
        &device::DeviceChangeset {
            f_cnt_up: Some(0),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let tests = vec![
        UplinkTest {
            name: "unconfirmed uplink with payload + ACK".into(),
            dev_eui: dev.dev_eui,
            device_queue_items: vec![device_queue::DeviceQueueItem {
                id: Uuid::nil().into(),
                dev_eui: dev.dev_eui,
                f_port: 1,
                f_cnt_down: Some(4),
                is_pending: true,
                ..Default::default()
            }],
            before_func: None,
            after_func: None,
            device_session: Some(ds.clone()),
            tx_info: tx_info.clone(),
            rx_info: rx_info.clone(),
            phy_payload: lrwn::PhyPayload {
                mhdr: lrwn::MHDR {
                    f_type: lrwn::FType::UnconfirmedDataUp,
                    major: lrwn::Major::LoRaWANR1,
                },
                payload: lrwn::Payload::MACPayload(lrwn::MACPayload {
                    fhdr: lrwn::FHDR {
                        devaddr: lrwn::DevAddr::from_be_bytes([1, 2, 3, 4]),
                        f_cnt: 10,
                        f_ctrl: lrwn::FCtrl {
                            ack: true,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                    f_port: Some(1),
                    frm_payload: Some(lrwn::FRMPayload::Raw(vec![1, 2, 3, 4])),
                }),
                mic: Some([132, 250, 228, 10]),
            },
            assert: vec![
                assert::f_cnt_up(dev.dev_eui, 11),
                assert::n_f_cnt_down(dev.dev_eui, 5),
                assert::ack_event(integration_pb::AckEvent {
                    device_info: Some(integration_pb::DeviceInfo {
                        tenant_name: t.name.clone(),
                        tenant_id: t.id.to_string(),
                        application_name: app.name.clone(),
                        application_id: app.id.to_string(),
                        device_profile_name: dp.name.clone(),
                        device_profile_id: dp.id.to_string(),
                        device_name: dev.name.clone(),
                        dev_eui: dev.dev_eui.to_string(),
                        device_class_enabled: common::DeviceClass::ClassC.into(),
                        ..Default::default()
                    }),
                    queue_item_id: Uuid::nil().to_string(),
                    acknowledged: true,
                    f_cnt_down: 4,
                    ..Default::default()
                }),
                assert::uplink_event(integration_pb::UplinkEvent {
                    device_info: Some(integration_pb::DeviceInfo {
                        tenant_name: t.name.clone(),
                        tenant_id: t.id.to_string(),
                        application_name: app.name.clone(),
                        application_id: app.id.to_string(),
                        device_profile_name: dp.name.clone(),
                        device_profile_id: dp.id.to_string(),
                        device_name: dev.name.clone(),
                        dev_eui: dev.dev_eui.to_string(),
                        device_class_enabled: common::DeviceClass::ClassC.into(),
                        ..Default::default()
                    }),
                    dev_addr: "01020304".into(),
                    tx_info: Some(tx_info.clone()),
                    rx_info: vec![rx_info.clone()],
                    f_cnt: 10,
                    f_port: 1,
                    dr: 0,
                    data: vec![215, 241, 112, 52],
                    region_config_id: "eu868".into(),
                    ..Default::default()
                }),
            ],
        },
        UplinkTest {
            name: "unconfirmed uplink with payload + notACK".into(),
            dev_eui: dev.dev_eui,
            device_queue_items: vec![device_queue::DeviceQueueItem {
                id: Uuid::nil().into(),
                dev_eui: dev.dev_eui,
                f_port: 1,
                f_cnt_down: Some(4),
                is_pending: true,
                ..Default::default()
            }],
            before_func: None,
            after_func: None,
            device_session: Some(ds.clone()),
            tx_info: tx_info.clone(),
            rx_info: rx_info.clone(),
            phy_payload: lrwn::PhyPayload {
                mhdr: lrwn::MHDR {
                    f_type: lrwn::FType::UnconfirmedDataUp,
                    major: lrwn::Major::LoRaWANR1,
                },
                payload: lrwn::Payload::MACPayload(lrwn::MACPayload {
                    fhdr: lrwn::FHDR {
                        devaddr: lrwn::DevAddr::from_be_bytes([1, 2, 3, 4]),
                        f_cnt: 10,
                        f_ctrl: lrwn::FCtrl {
                            ack: false,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                    f_port: Some(1),
                    frm_payload: Some(lrwn::FRMPayload::Raw(vec![1, 2, 3, 4])),
                }),
                mic: Some([104, 147, 35, 121]),
            },
            assert: vec![
                assert::f_cnt_up(dev.dev_eui, 11),
                assert::n_f_cnt_down(dev.dev_eui, 5),
                assert::ack_event(integration_pb::AckEvent {
                    device_info: Some(integration_pb::DeviceInfo {
                        tenant_name: t.name.clone(),
                        tenant_id: t.id.to_string(),
                        application_name: app.name.clone(),
                        application_id: app.id.to_string(),
                        device_profile_name: dp.name.clone(),
                        device_profile_id: dp.id.to_string(),
                        device_name: dev.name.clone(),
                        dev_eui: dev.dev_eui.to_string(),
                        device_class_enabled: common::DeviceClass::ClassC.into(),
                        ..Default::default()
                    }),
                    queue_item_id: Uuid::nil().to_string(),
                    acknowledged: false,
                    f_cnt_down: 4,
                    ..Default::default()
                }),
                assert::uplink_event(integration_pb::UplinkEvent {
                    device_info: Some(integration_pb::DeviceInfo {
                        tenant_name: t.name.clone(),
                        tenant_id: t.id.to_string(),
                        application_name: app.name.clone(),
                        application_id: app.id.to_string(),
                        device_profile_name: dp.name.clone(),
                        device_profile_id: dp.id.to_string(),
                        device_name: dev.name.clone(),
                        dev_eui: dev.dev_eui.to_string(),
                        device_class_enabled: common::DeviceClass::ClassC.into(),
                        ..Default::default()
                    }),
                    dev_addr: "01020304".into(),
                    tx_info: Some(tx_info.clone()),
                    rx_info: vec![rx_info.clone()],
                    f_cnt: 10,
                    f_port: 1,
                    dr: 0,
                    data: vec![215, 241, 112, 52],
                    region_config_id: "eu868".into(),
                    ..Default::default()
                }),
            ],
        },
    ];

    for tst in &tests {
        let _ = device::partial_update(
            dev.dev_eui,
            &device::DeviceChangeset {
                f_cnt_up: Some(dev.f_cnt_up),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        test::run_test(tst).await;
    }
}
