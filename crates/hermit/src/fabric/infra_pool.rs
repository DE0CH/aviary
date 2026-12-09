//! EC2 / Spot host provisioning and infrastructure pool lifecycle (hermit 13.5, 13.6, 13.9).
//!
//! Isolates AWS EC2-specific host operations — Spot signal translation, capacity planning, `RunInstances` with
//! Spot-to-On-Demand fallback, `TerminateInstances`, EC2 reconcile, and S3 image bucket pruning — so the scaler,
//! start task, and freeze/evict paths stay cloud- and Spot-agnostic (reading only [`HostDrain`]).

use std::collections::{BTreeSet, HashMap, HashSet    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};
use std::net::IpAddr;
use std::time::Duration;

use time::OffsetDateTime;

use crate::config::{Config, parse_quantity    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};
use crate::db::LOCK_CLASS;
use crate::fabric::ec2::{self, Instance    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};
use crate::fabric::gvisor::now_ms;
use crate::fabric::hosts::{self, HostDrain, HostKind, HostRow, HostStatus    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};
use crate::fabric::placement::{self, Rules    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};
use crate::fabric::{FabricError, Launch, gvisor::Gvisor    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};
use crate::{Core, ms    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};

/// Lock 7300/7: a host launch (the `booting` rows are inserted and committed; `RunInstances` runs after).
pub const LOCK_LAUNCH: i32 = 7;
/// Demand hints count for this long (13.5).
pub const DEMAND_WINDOW: Duration = Duration::from_secs(120);
/// A live row whose instance is missing is lost after this long (13.9).
pub const MISSING_INSTANCE: Duration = Duration::from_secs(120);
/// Random names drawn for a new host before the launch pass gives up (one in 16.7 million is taken per held name).
pub const HOST_NAME_TRIES: usize = 8;
/// EC2's user data limit.
pub const USER_DATA_MAX: usize = 16 << 10;
/// How long an image stays in the bucket after it was put there, used or not (a pin follows its publish by minutes).
const IMAGE_FRESH: Duration = Duration::from_hours(24);
/// Images of sandboxes started this recently are kept (a replica of a rollout may still start on the image before).
const IMAGE_RECENT_STARTS: Duration = Duration::from_hours(7 * 24);

fn secs(v: u32) -> Duration {
    Config::secs(v)
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

fn age(now: OffsetDateTime, t: OffsetDateTime) -> Duration {
    (now - t).try_into().unwrap_or(Duration::ZERO)
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

/// Threshold below which a Spot rebalance or interruption triggers a cooldown on `(subnet, instance_type)` (5 min).
pub const EARLY_REBALANCE_MS: i64 = 5 * 60 * 1000;

/// Tracks temporary cooldowns for `(subnet_id, instance_type)` pairs that recently received an early (<5 min)
/// AWS Spot rebalance recommendation or interruption notice, avoiding repeated launches into a churning Spot pool.
#[derive(Clone, Debug, Default)]
pub struct SpotCooldowns {
    until_ms: std::collections::BTreeMap<(String, String), i64>,
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

impl SpotCooldowns {
    /// Marks `(subnet, instance_type)` cooled down until `now_ms + cooldown_ms`.
    pub fn record(&mut self, subnet: &str, instance_type: &str, now_ms: i64, cooldown_ms: i64) {
        self.until_ms
            .insert((subnet.to_owned(), instance_type.to_owned()), now_ms.saturating_add(cooldown_ms));
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

    /// Returns true if `(subnet, instance_type)` is currently in cooldown at `now_ms`.
    #[must_use]
    pub fn is_cooled_down(&self, subnet: &str, instance_type: &str, now_ms: i64) -> bool {
        self.until_ms
            .get(&(subnet.to_owned(), instance_type.to_owned()))
            .is_some_and(|&u| now_ms < u)
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

    /// Orders candidate `(subnet, instance_type)` pairs for Spot launch: non-cooled-down candidates first.
    #[must_use]
    pub fn spot_candidates<'a>(
        &self,
        subnets: &[&'a str],
        instance_types: &[Option<&'a str>],
        now_ms: i64,
    ) -> Vec<(&'a str, Option<&'a str>)> {
        let mut healthy = Vec::new();
        for &sub in subnets {
            for &ity in instance_types {
                let key_ty = ity.unwrap_or("default");
                if !self.is_cooled_down(sub, key_ty, now_ms) {
                    healthy.push((sub, ity));
                    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
                #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
        healthy
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

/// Cloud/infrastructure drain signal decoded from a host's heartbeat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostSignal {
    pub drain: HostDrain,
    pub event_kind: &'static str,
    pub message: &'static str,
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

/// Translates cloud-specific host heartbeat flags (EC2 Spot interruption notice / rebalance recommendation) into
/// a generic [`HostDrain`] decision and audit event metadata.
#[must_use]
pub fn classify_host_signals(kind: HostKind, heartbeat: &sandboxd_api::Host) -> Option<HostSignal> {
    if kind != HostKind::Aws {
        return None;
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
    if heartbeat.spot_interrupted {
        Some(HostSignal {
            drain: HostDrain::Urgent,
            event_kind: "spot-interrupted",
            message: "EC2 Spot interruption notice: retiring host",
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
})
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
} else if heartbeat.spot_rebalance {
        Some(HostSignal {
            drain: HostDrain::Graceful,
            event_kind: "spot-rebalance",
            message: "EC2 Spot rebalance recommendation: retiring host early",
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
})
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
} else {
        None
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

/// The numbers behind a launch decision (13.5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Free slots on placeable hosts.
    pub available: u32,
    /// Booting AWS hosts x `per_host`.
    pub pending: u32,
    pub per_host: u32,
    /// Demand hints younger than 120 s.
    pub demand: u32,
    /// Starting rows in phase `host`.
    pub waiting: u32,
    /// Sandboxes on retiring hosts (transient launches only).
    pub retiring: u32,
    pub need: u32,
    pub want: i64,
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

/// The plan, inside the launch's transaction.
///
/// # Errors
/// A database error.
pub async fn plan_in(
    t: &aviary_pg::Tx<'_>,
    cfg: &Config,
    rules: &Rules,
    transient: bool,
) -> Result<Plan, aviary_pg::Error> {
    let f = &cfg.file.fabric;
    let sizing = rules.sizing;
    let available: u32 = placement::slots_in(t, rules).await?.iter().map(|s| s.free).sum();
    let latest = t
        .query_opt(
            "select mem_total, mem_reserve, cpus from hosts where kind = 'aws' and mem_total is not null
             order by created_at desc limit 1",
            &[],
        )
        .await?;
    let per_host = if let Some(r) = latest {
        sizing.slots(r.try_get(0)?, r.try_get(1)?, r.try_get(2)?, None)
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
} else {
        let fb = &f.aws.fallback_host;
        sizing.slots(
            i64::try_from(parse_quantity(&fb.memory).unwrap_or(0)).unwrap_or(0),
            i64::try_from(parse_quantity(&fb.reserve).unwrap_or(0)).unwrap_or(0),
            i32::try_from(fb.cpus).unwrap_or(0),
            None,
        )
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
    .max(1);
    let count = |r: aviary_pg::Row| -> Result<u32, aviary_pg::Error> {
        Ok(u32::try_from(r.try_get::<_, i64>(0)?).unwrap_or(u32::MAX))
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};
    let booting = count(
        t.query_one(
            "select count(*) from hosts where kind = 'aws' and status = 'booting'",
            &[],
        )
        .await?,
    )?;
    let waiting = count(
        t.query_one(
            "select count(*) from sandboxes where status = 'starting' and phase = 'host'",
            &[],
        )
        .await?,
    )?;
    let window = ms(DEMAND_WINDOW);
    let demand = count(
        t.query_one(
            "select count(*) from demand_hints where at > now() - $1::bigint * interval '1 millisecond'",
            &[&window],
        )
        .await?,
    )?;
    let retiring = if transient {
        count(
            t.query_one(
                "select count(*) from sandboxes s join hosts h on h.name = s.host
                 where s.status <> 'gone' and h.status = 'retiring'",
                &[],
            )
            .await?,
        )?
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
} else {
        0
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};
    let pending = booting.saturating_mul(per_host);
    let need = f.spare_slots + demand + waiting + retiring;
    Ok(Plan {
        available,
        pending,
        per_host,
        demand,
        waiting,
        retiring,
        need,
        want: i64::from(need) - i64::from(available) - i64::from(pending),
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
})
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

/// A host the launch decided on: its row is committed `booting` before `RunInstances`.
struct Planned {
    name: String,
    keys: ec2::WgKeys,
    wg_ip: IpAddr,
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

/// Cloud host pool operations bound to a fabric and replica core.
pub struct InfraPool<'a> {
    g: &'a Gvisor,
    core: &'a Core,
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

impl std::fmt::Debug for InfraPool<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InfraPool").finish_non_exhaustive()
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

impl<'a> InfraPool<'a> {
    #[must_use]
    pub fn new(g: &'a Gvisor, core: &'a Core) -> Self {
        Self { g, core     #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

    /// `launch(reason, transient)` (13.5): under lock 7300/7 decides and inserts the `booting` rows and commits;
    /// then `RunInstances` for each (Spot with automatic On-Demand fallback when enabled).
    ///
    /// # Errors
    /// A database error.
    pub async fn launch(&self, reason: &str, transient: bool) -> Result<Launch, FabricError> {
        launch(self.g, self.core, reason, transient).await
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

    /// `TerminateInstances` for a host whose row is already `gone`, and its `terminate` event.
    pub async fn terminate_instance(&self, h: &HostRow, reason: &str) {
        terminate_instance(self.g, self.core, h, reason).await;
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

    /// 13.9: terminates unknown instances older than `orphanInstanceSeconds`, fills in missing private addresses,
    /// and returns live host rows whose cloud instances have vanished past [`MISSING_INSTANCE`].
    ///
    /// # Errors
    /// A database or EC2 API error.
    pub async fn reconcile(&self) -> Result<Vec<HostRow>, FabricError> {
        reconcile(self.g, self.core).await
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

    /// `fabric.aws.pruneImages`: removes unused image objects from the S3 image bucket.
    ///
    /// # Errors
    /// A database or S3 API error.
    pub async fn prune_images(&self) -> Result<(), FabricError> {
        prune_images(self.g, self.core).await
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

/// `launch(reason, transient)` (13.5): under lock 7300/7 decides and inserts the `booting` rows and commits; then
/// `RunInstances` for each. `transient`: one more than `maxHosts` while a retiring host still has sandboxes.
///
/// # Errors
/// A database error.
pub async fn launch(g: &Gvisor, core: &Core, reason: &str, transient: bool) -> Result<Launch, FabricError> {
    let f = &core.cfg.file.fabric;
    let enabled: bool = core
        .pool
        .get()
        .await?
        .query_one("select sandboxes_enabled from controls where id = 1", &[])
        .await?
        .try_get(0)?;
    if f.aws.max_hosts == 0 || !enabled || g.ec2.is_none() || g.host_secrets.is_none() {
        return Ok(Launch::Off);
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
    let sizing = Gvisor::sizing(&core.cfg);
    let dead = secs(f.host_dead_seconds);
    let cfg = core.cfg.clone();
    let max_hosts = f.aws.max_hosts;
    let host_cidr = f.host_cidr.clone();
    let gateway = f.gateway.name.clone();
    // borrowed: the transaction may run more than once (aviary_pg::tx!)
    let (cfg, host_cidr, gateway) = (&cfg, &host_cidr, &gateway);
    let decided = aviary_pg::tx!(&core.pool, |t| -> Result<
        (Launch, Vec<Planned>, Plan, String),
        FabricError,
    > {
        t.execute(
            "select pg_advisory_xact_lock($1::int4, $2::int4)",
            &[&LOCK_CLASS, &LOCK_LAUNCH],
        )
        .await?;
        let rules = placement::rules_in(t, sizing, dead).await?;
        let plan = plan_in(t, cfg, &rules, transient).await?;
        if plan.want <= 0 {
            return Ok((Launch::Planned, Vec::new(), plan, String::new()));
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
        let hosts = hosts::live_in(t).await?;
        let aws: Vec<&HostRow> = hosts.iter().filter(|h| h.kind == HostKind::Aws).collect();
        let retiring = aws.iter().filter(|h| h.status == HostStatus::Retiring).count();
        let cap = if transient && retiring > 0 {
            max_hosts + 1
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
} else {
            max_hosts
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};
        let count = if transient { aws.len()     #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
} else { aws.len() - retiring     #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};
        let room = i64::from(cap) - i64::try_from(count).unwrap_or(i64::MAX);
        let n = (plan.want + i64::from(plan.per_host) - 1) / i64::from(plan.per_host);
        let n = n.min(room);
        if n <= 0 {
            return Ok((Launch::Full, Vec::new(), plan, String::new()));
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
        let Some(gw_key) = hosts
            .iter()
            .find(|h| h.name == *gateway)
            .and_then(|h| h.wg_public_key.clone())
        else {
            // before the gateway's first heartbeat: the next pass launches (the waiting start counts)
            return Ok((Launch::Planned, Vec::new(), plan, String::new()));
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};
        let mut used: BTreeSet<IpAddr> = hosts.iter().map(|h| h.wg_ip).collect();
        let mut planned = Vec::new();
        for _ in 0..n {
            let ip = placement::free_address(host_cidr, &used, 10, Some(251))
                .ok_or_else(|| FabricError("no free host address".into()))?;
            let ip = IpAddr::V4(ip);
            used.insert(ip);
            let keys = ec2::wg_keys().map_err(|_| FabricError("no random source".into()))?;
            let url = format!("https://{ip    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}:{    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}", sandboxd_api::PORT);
            let name = insert_host(t, &url, ip, &keys.public_key, &|| {
                ec2::host_name().map_err(|_| FabricError("no random source".into()))
                #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
})
            .await?;
            planned.push(Planned { name, keys, wg_ip: ip     #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
});
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
        Ok((Launch::Launched, planned, plan, gw_key))
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
})
    .await?;
    let (answer, planned, plan, gw_key) = decided;
    if planned.is_empty() {
        return Ok(answer);
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
    let why = format!(
        "{reason    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}; need {    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
} (demand {    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}, waiting {    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}), planned {    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
} (available {    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}, pending {    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}), {    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
} slots per host",
        plan.need,
        plan.demand,
        plan.waiting,
        plan.available + plan.pending,
        plan.available,
        plan.pending,
        plan.per_host
    );
    for p in planned {
        run_instance(g, core, &p, &gw_key, &why, transient).await?;
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
    Ok(Launch::Launched)
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

/// Inserts a new host's `booting` row under a name from `names` (the launch pass: [`ec2::host_name`], random), drawn
/// again while the name is one `hosts` holds already (an imported old host, hermit 22.3, or an earlier one of
/// hermit's own); returns the name.
///
/// # Errors
/// The database, `names`, or [`HOST_NAME_TRIES`] names all taken.
pub async fn insert_host(
    t: &aviary_pg::Tx<'_>,
    url: &str,
    ip: IpAddr,
    public_key: &str,
    names: &(dyn Fn() -> Result<String, FabricError> + Sync),
) -> Result<String, FabricError> {
    for _ in 0..HOST_NAME_TRIES {
        let name = names()?;
        let made = t
            .execute(
                "insert into hosts (name, kind, url, wg_ip, wg_public_key, status)
                 values ($1, 'aws', $2, $3, $4, 'booting') on conflict (name) do nothing",
                &[&name, &url, &ip, &public_key],
            )
            .await?;
        if made == 1 {
            return Ok(name);
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
    Err(FabricError("no free host name".into()))
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

/// The user data of a new host (13.5); at most 16 KiB.
#[must_use]
pub fn user_data(
    cfg: &Config,
    name: &str,
    wg_ip: IpAddr,
    private_key: &str,
    gateway_key: &str,
    s: &crate::fabric::gvisor::HostSecrets,
) -> serde_json::Value {
    let f = &cfg.file.fabric;
    let gw_ip = crate::fabric::scaler::gateway_ip(&f.gateway.url)
        .map(|i| i.to_string())
        .unwrap_or_default();
    let mut ud = serde_json::json!({
        "host": {
            "name": name,
            "role": "burst",
            "wgAddress": wg_ip.to_string(),
            "hostCidr": f.host_cidr,
            "controlCidr": f.control_cidr,
            "sandboxCidr": f.sandbox_cidr,
            "egressVip": f.egress_vip.to_string(),
            "egressPorts": f.egress_ports.iter().map(|p| [p.vip, p.target]).collect::<Vec<_>>(),
            "reserveMemory": parse_quantity(&f.aws.fallback_host.reserve).unwrap_or(1 << 30),
            // the image bucket when the deployment has one, else the gateway's image server
            "imageSource": f.aws.image_source().unwrap_or_else(|| format!("http://{gw_ip    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}:{    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}", sandboxd_api::IMAGE_PORT)),
            // sandboxd's host.json names the hub peer `hub` (crates/sandboxd/src/config.rs)
            "hub": {
                "publicKey": gateway_key,
                "endpoint": f.gateway.endpoint,
                "allowedIps": [f.host_cidr.clone(), f.control_cidr.clone(), format!("{    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}/32", f.egress_vip)],
                #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
},
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
},
        "wgPrivateKey": private_key,
        "tls": { "ca": s.ca, "cert": s.cert, "key": s.key     #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
},
        "juicefs": { "metaUrl": s.juicefs_meta_url, "metaPassword": s.juicefs_meta_password, "rootSquash": "1000:1000"     #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
},
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
});
    // named only when on: a deployment without it sends the host.json it always sent
    if f.direct_egress {
        ud["host"]["directEgress"] = true.into();
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
    ud
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

#[allow(clippy::many_single_char_names)]
async fn run_instance(
    g: &Gvisor,
    core: &Core,
    p: &Planned,
    gw_key: &str,
    reason: &str,
    transient: bool,
) -> Result<(), FabricError> {
    let (Some(ec2), Some(secrets)) = (&g.ec2, &g.host_secrets) else {
        return Ok(());
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};
    let f = &core.cfg.file.fabric;
    let ud = user_data(&core.cfg, &p.name, p.wg_ip, &p.keys.private_key, gw_key, secrets).to_string();
    let mut tags: Vec<(String, String)> = f.aws.tags.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    tags.push(("Name".into(), format!("hermit-host-{    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}", p.name)));
    let mut market = if f.aws.spot { "spot"     #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
} else { "on-demand"     #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};
    let mut spot_fallback: Option<String> = None;
    let subnets = f.aws.effective_subnets();
    let instance_types = f.aws.effective_instance_types();
    let mut chosen_subnet = subnets.first().copied().unwrap_or(f.aws.subnet.as_str()).to_owned();
    let mut chosen_type = instance_types.first().copied().flatten().map(str::to_owned);
    let now_ms = time::OffsetDateTime::now_utc().unix_timestamp() * 1000;
    let r = if ud.len() > USER_DATA_MAX {
        Err(ec2::Ec2Error {
            code: "UserDataTooLarge".into(),
            message: format!("{    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
} bytes of user data", ud.len()),
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
})
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
} else if f.aws.spot {
        let candidates = g
            .spot_cooldowns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .spot_candidates(&subnets, &instance_types, now_ms);
        let mut spot_res: Option<Result<ec2::Instance, ec2::Ec2Error>> = None;
        let mut last_fallback_code: Option<String> = None;
        for (sub, ity) in candidates {
            let ov = ec2::LaunchOverrides {
                subnet_id: Some(sub),
                instance_type: ity,
                #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};
            match ec2.run_instance_with(&f.aws.launch_template, &ud, &tags, true, ov).await {
                Ok(inst) => {
                    chosen_subnet = sub.to_owned();
                    chosen_type = ity.map(str::to_owned);
                    spot_res = Some(Ok(inst));
                    break;
                    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
                Err(e) if ec2::is_spot_fallback_error(&e.code) => {
                    tracing::warn!(
                        host = %p.name,
                        subnet = sub,
                        instance_type = ity.unwrap_or("template-default"),
                        code = %e.code,
                        error = %e.message,
                        "AWS Spot launch failed on candidate; trying next AZ/type"
                    );
                    last_fallback_code = Some(e.code);
                    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
                Err(e) => {
                    spot_res = Some(Err(e));
                    break;
                    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
                #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
        match spot_res {
            Some(res) => res,
            None => {
                market = "on-demand";
                spot_fallback = last_fallback_code.or_else(|| Some("SpotCooldownExhausted".into()));
                let ov = ec2::LaunchOverrides {
                    subnet_id: Some(chosen_subnet.as_str()),
                    instance_type: chosen_type.as_deref(),
                    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};
                tracing::warn!(
                    host = %p.name,
                    subnet = %chosen_subnet,
                    reason = spot_fallback.as_deref().unwrap_or("unknown"),
                    "all Spot candidates failed or cooled down; falling back to on-demand"
                );
                ec2.run_instance_with(&f.aws.launch_template, &ud, &tags, false, ov)
                    .await
                #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
} else {
        let ov = ec2::LaunchOverrides {
            subnet_id: Some(chosen_subnet.as_str()),
            instance_type: chosen_type.as_deref(),
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};
        ec2.run_instance_with(&f.aws.launch_template, &ud, &tags, false, ov)
            .await
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};
    let c = core.pool.get().await?;
    match r {
        Ok(inst) => {
            let init_info = serde_json::json!({
                "subnetId": chosen_subnet,
                "instanceType": chosen_type,
                #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
});
            c.execute(
                "update hosts set instance_id = $2, private_ip = $3, info = coalesce(info, '{    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}'::jsonb) || $4::jsonb where name = $1",
                &[&p.name, &inst.id, &inst.private_ip, &init_info],
            )
            .await?;
            tracing::info!(
                host = %p.name,
                instance = %inst.id,
                subnet = %chosen_subnet,
                instance_type = chosen_type.as_deref().unwrap_or("template-default"),
                market,
                reason,
                "AWS host launched"
            );
            let mut ev = serde_json::json!({
                "instance": inst.id,
                "subnet": chosen_subnet,
                "instanceType": chosen_type,
                "reason": reason,
                "transient": transient,
                "market": market
                #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
});
            if let Some(code) = &spot_fallback {
                ev["spotFallback"] = serde_json::json!(code);
                #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
            hosts::event(&core.pool, "launch", Some(&p.name), None, ev).await;
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
        Err(e) => {
            let why = crate::db::clip(&format!("launch failed: {e    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}"), 500);
            c.execute(
                "update hosts set status = 'gone', gone_at = now(), gone_reason = $2 where name = $1",
                &[&p.name, &why],
            )
            .await?;
            tracing::error!(host = %p.name, code = %e.code, error = %e.message, "AWS launch failed");
            hosts::event(
                &core.pool,
                "launch-failed",
                Some(&p.name),
                None,
                serde_json::json!({"reason": reason, "code": e.code, "error": crate::db::clip(&e.message, 300)    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}),
            )
            .await;
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
    Ok(())
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

/// `TerminateInstances` for a host whose row is already `gone`, and its `terminate` event.
pub async fn terminate_instance(g: &Gvisor, core: &Core, h: &HostRow, reason: &str) {
    if let (Some(id), Some(ec2)) = (&h.instance_id, &g.ec2)
        && let Err(e) = ec2.terminate(std::slice::from_ref(id)).await
    {
        // the reconcile terminates it as an orphan later
        tracing::warn!(host = %h.name, error = %e, "terminate failed");
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
    let up_ms = ms(age(OffsetDateTime::now_utc(), h.created_at));
    hosts::event(
        &core.pool,
        "terminate",
        Some(&h.name),
        None,
        serde_json::json!({"instance": h.instance_id, "reason": reason, "upMs": up_ms    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}),
    )
    .await;
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

/// 13.9: unknown instances older than `orphanInstanceSeconds` are terminated; missing private addresses are filled
/// in; live rows whose instance has vanished past [`MISSING_INSTANCE`] are returned so the caller marks them lost.
///
/// # Errors
/// A database or EC2 API error.
pub async fn reconcile(g: &Gvisor, core: &Core) -> Result<Vec<HostRow>, FabricError> {
    let Some(ec2) = &g.ec2 else {
        return Ok(Vec::new());
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};
    let f = &core.cfg.file.fabric;
    let tags: Vec<(String, String)> = f.aws.tags.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let insts = ec2.describe(&tags).await.map_err(|e| FabricError(e.to_string()))?;
    let rows: Vec<HostRow> = core
        .pool
        .get()
        .await?
        .query("select * from hosts where kind = 'aws'", &[])
        .await?
        .iter()
        .map(HostRow::from_row)
        .collect::<Result<_, _>>()?;
    let known: HashMap<&str, &HostRow> = rows
        .iter()
        .filter(|r| r.status != HostStatus::Gone)
        .filter_map(|r| Some((r.instance_id.as_deref()?, r)))
        .collect();
    let now = now_ms();
    let orphans: Vec<String> = insts
        .iter()
        .filter(|i| {
            !known.contains_key(i.id.as_str())
                && i.state != "shutting-down"
                && now - i.launched_ms > ms(secs(f.orphan_instance_seconds))
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
})
        .map(|i| i.id.clone())
        .collect();
    if !orphans.is_empty() {
        tracing::warn!(instances = ?orphans, "terminating instances hermit does not know");
        ec2.terminate(&orphans).await.map_err(|e| FabricError(e.to_string()))?;
        for id in &orphans {
            hosts::event(
                &core.pool,
                "terminate",
                None,
                None,
                serde_json::json!({"instance": id, "reason": "orphan"    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}),
            )
            .await;
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
    let running: HashMap<&str, &Instance> = insts.iter().map(|i| (i.id.as_str(), i)).collect();
    let mut missing = Vec::new();
    for h in known.values() {
        let id = h.instance_id.as_deref().unwrap_or_default();
        match running.get(id) {
            None if age(OffsetDateTime::now_utc(), h.created_at) > MISSING_INSTANCE => {
                missing.push((*h).clone());
                #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
            Some(i) if h.private_ip.is_none() && i.private_ip.is_some() => {
                core.pool
                    .get()
                    .await?
                    .execute(
                        "update hosts set private_ip = $2 where name = $1",
                        &[&h.name, &i.private_ip],
                    )
                    .await?;
                #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
            _ => {    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
    Ok(missing)
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

/// The image objects to delete: `images/<64 hex>.tar.zst` whose digest (`sha256:<hex>`) is not in `keep` and that were
/// written before `fresh_before` (unix ms). Any other key is left alone.
#[must_use]
pub fn unused_images<S: std::hash::BuildHasher>(
    objects: &[(String, i64)],
    keep: &HashSet<String, S>,
    fresh_before: i64,
) -> Vec<String> {
    objects
        .iter()
        .filter(|(k, at)| {
            let Some(hex) = k.strip_prefix("images/").and_then(|r| r.strip_suffix(".tar.zst")) else {
                return false;
                #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};
            hex.len() == 64
                && hex.bytes().all(|c| c.is_ascii_hexdigit())
                && !keep.contains(&format!("sha256:{hex    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}"))
                && *at < fresh_before
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
})
        .map(|(k, _)| k.clone())
        .collect()
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

/// `fabric.aws.pruneImages`: the bucket's images no one uses go ([`unused_images`] over the configured image, the
/// images of the sandboxes not gone and of those started in the last [`IMAGE_RECENT_STARTS`]).
///
/// # Errors
/// A database or S3 API error.
pub async fn prune_images(g: &Gvisor, core: &Core) -> Result<(), FabricError> {
    let aws = &core.cfg.file.fabric.aws;
    let (Some(ec2), Some(bucket), true) = (&g.ec2, &aws.image_bucket, aws.prune_images) else {
        return Ok(());
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
};
    let recent = ms(IMAGE_RECENT_STARTS);
    let mut keep: HashSet<String> = core
        .pool
        .get()
        .await?
        .query(
            "select distinct image from sandboxes
              where image is not null and (status <> 'gone' or created_at > now() - $1::bigint * interval '1 millisecond')",
            &[&recent],
        )
        .await?
        .iter()
        .map(|r| r.get::<_, String>(0))
        .collect();
    keep.insert(core.cfg.image_digest.clone());
    let objects = ec2
        .list_objects(bucket, "images/")
        .await
        .map_err(|e| FabricError(e.to_string()))?;
    for key in unused_images(&objects, &keep, now_ms() - ms(IMAGE_FRESH)) {
        match ec2.delete_object(bucket, &key).await {
            Ok(()) => tracing::info!(bucket = %bucket, key = %key, "image no one uses deleted"),
            Err(e) => tracing::warn!(bucket = %bucket, key = %key, error = %e, "image no one uses: delete failed"),
            #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
    Ok(())
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn sample_host() -> sandboxd_api::Host {
        serde_json::from_str(include_str!("../../../sandboxd-api/fixtures/host.json")).unwrap()
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

    #[test]
    fn classify_host_signals_translates_spot_notices_to_host_drain() {
        let mut h = sample_host();
        assert_eq!(classify_host_signals(HostKind::Aws, &h), None);
        assert_eq!(classify_host_signals(HostKind::Gateway, &h), None);

        h.spot_rebalance = true;
        let sig = classify_host_signals(HostKind::Aws, &h).unwrap();
        assert_eq!(sig.drain, HostDrain::Graceful);
        assert_eq!(sig.event_kind, "spot-rebalance");
        assert_eq!(classify_host_signals(HostKind::Gateway, &h), None);

        h.spot_interrupted = true;
        let sig = classify_host_signals(HostKind::Aws, &h).unwrap();
        assert_eq!(sig.drain, HostDrain::Urgent);
        assert_eq!(sig.event_kind, "spot-interrupted");
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}

    #[test]
    fn unused_images_keep_what_is_used_or_fresh_and_only_touch_image_keys() {
        let h = |c: &str| c.repeat(32);
        let objects = vec![
            (format!("images/{    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}.tar.zst", h("aa")), 10),
            (format!("images/{    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}.tar.zst", h("bb")), 10),
            (format!("images/{    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}.tar.zst", h("cc")), 1_000),
            ("images/short.tar.zst".to_owned(), 10),
            ("frozen/x/y".to_owned(), 10),
        ];
        let keep: HashSet<String> = [format!("sha256:{    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}", h("aa"))].into_iter().collect();
        assert_eq!(
            unused_images(&objects, &keep, 500),
            vec![format!("images/{    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}.tar.zst", h("bb"))]
        );
        #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }
}
