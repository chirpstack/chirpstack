use std::env;
use std::sync::{LazyLock, Mutex, Once};
use std::time::Duration;

use crate::{adr, config, region, storage};

mod assert;
mod class_a_pr_test;
mod class_a_test;
mod class_b_test;
mod class_c_test;
mod multicast_test;
mod otaa_js_test;
mod otaa_pr_test;
mod otaa_test;
mod relay_class_a_test;
mod relay_otaa_test;
mod tx_ack_test;

static TRACING_INIT: Once = Once::new();

static TEST_MUX: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

pub struct TestGuard<'a> {
    _guard: std::sync::MutexGuard<'a, ()>,
    #[cfg(feature = "sqlite")]
    sqlite_directory: Option<tempfile::TempDir>,
}

#[cfg(feature = "sqlite")]
impl Drop for TestGuard<'_> {
    fn drop(&mut self) {
        {
            // Close pooled handles before deleting the database and its journal.
            // Keep TEST_MUX locked until cleanup completes.
            storage::close_test_sqlite_pool();
            if let Some(directory) = self.sqlite_directory.take() {
                directory.close().expect("remove temporary SQLite database");
            }
        }
    }
}

pub async fn prepare<'a>() -> TestGuard<'a> {
    dotenv::dotenv().ok();
    dotenv::from_filename(".env.local").ok();

    // Set a mutex lock to make sure database dependent tests are not overlapping. At the end of
    // the function the guard is returned, so that the mutex guard can be kept during the lifetime
    // of the function running the tests.
    let guard = TestGuard {
        _guard: TEST_MUX.lock().unwrap(),
        #[cfg(feature = "sqlite")]
        sqlite_directory: Some(tempfile::tempdir().unwrap()),
    };

    // Set logger
    TRACING_INIT.call_once(|| {
        tracing_subscriber::fmt::init();
    });

    // set test config
    let mut conf: config::Configuration = Default::default();
    conf.postgresql.dsn = env::var("TEST_POSTGRESQL_DSN").unwrap();
    conf.redis.servers = vec![env::var("TEST_REDIS_URL").unwrap()];
    conf.sqlite.path = ":memory:".to_string();
    // Every SQLite test gets a fresh shared file by default, including in CI.
    #[cfg(feature = "sqlite")]
    {
        conf.sqlite.path = guard
            .sqlite_directory
            .as_ref()
            .unwrap()
            .path()
            .join("test.sqlite")
            .to_str()
            .unwrap()
            .to_string();
    }
    conf.network.enabled_regions = vec!["eu868".to_string()];
    conf.network.scheduler.class_b_schedule_advance = Duration::from_secs(128 * 2);
    conf.regions = vec![config::Region {
        id: "eu868".to_string(),
        description: "EU868".to_string(),
        common_name: lrwn::region::CommonName::EU868,
        user_info: "".into(),
        network: config::RegionNetwork {
            installation_margin: 10.0,
            rx1_delay: 1,
            rx2_frequency: 869525000,
            gateway_prefer_min_margin: 10.0,
            downlink_tx_power: -1,
            min_dr: 0,
            max_dr: 5,
            uplink_max_eirp: 16.0,
            class_b: config::ClassB {
                ping_slot_dr: 0,
                ping_slot_frequency: 868100000,
            },
            extra_channels: Vec::new(),
            enabled_uplink_channels: Vec::new(),
            ..Default::default()
        },
        gateway: config::RegionGateway {
            force_gws_private: false,
            channels: vec![],
            backend: config::GatewayBackend {
                enabled: "mqtt".into(),
                mqtt: config::GatewayBackendMqtt {
                    topic_prefix: "eu868".into(),
                    ..Default::default()
                },
            },
        },
    }];
    config::set(conf);

    // setup storage
    storage::setup().await.unwrap();

    // reset db
    storage::reset_db().await.unwrap();

    // flush redis db
    storage::reset_redis().await.unwrap();

    // setup region
    region::setup().unwrap();

    // setup adr
    adr::setup().await.unwrap();

    guard
}
