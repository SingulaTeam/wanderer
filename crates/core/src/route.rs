//! Which nodes a chain runs through.
//!
//! The person asks for a route: a country, or any, for each hop, entry first.
//! Every Control Plane lists the nodes it holds, and a hop is a node named at
//! the Control Plane that holds it — an anonymous chain's leg is never routed
//! to another operator's Control Plane, and a named node is served or
//! refused, never swapped.
//!
//! Unless the person allows otherwise, no two hops share an operator: the
//! owner of a hop's node and the owner of the Control Plane that admits it
//! are both that hop's operators, since either sees its session. Two hops
//! with one operator are one hop to that operator. Only the client can check
//! this — it is the one party that sees every hop.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use rand::seq::SliceRandom as _;
use serde::Serialize;
use singula::client::{Country, Singula};
use singula::{Address, StarId};
use tokio::task::JoinSet;

/// How long a Control Plane has to list its nodes.
const LIST_TIMEOUT: Duration = Duration::from_secs(8);

/// How long the others have once one Control Plane has listed nodes: long
/// enough for the ones that answer to widen the choice, short enough that a
/// silent one does not hold the connection.
const LIST_GRACE: Duration = Duration::from_millis(1500);

/// The most hops a route may have.
pub const MAX_HOPS: usize = wanderer_tunnel::plan::MAX_HOPS;

/// What the person asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    /// A country for each hop, entry first; `None` for any.
    pub hops: Vec<Option<Country>>,
    /// Whether hops may share an operator.
    pub same_operator: bool,
}

/// A node on offer, with who runs it.
#[derive(Debug, Clone, PartialEq)]
pub struct Offered {
    /// The Control Plane that holds it.
    pub cp: StarId,
    /// The owner of that Control Plane, if it was read.
    pub cp_owner: Option<Address>,
    /// The node.
    pub node: StarId,
    /// Where it says it is.
    pub country: Option<Country>,
    /// How busy it is, from 0 to 1.
    pub load: f32,
    /// The owner of the node, if it was read.
    pub node_owner: Option<Address>,
}

/// One hop of a chosen route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pick {
    /// The Control Plane to open the hop's session at.
    pub cp: StarId,
    /// The node to name.
    pub node: StarId,
}

/// Why no route could be built: the first hop that could not be filled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Gap {
    /// The hop, counting from 1.
    pub hop: u8,
    /// Its country, if one was asked for.
    pub country: Option<String>,
    /// Whether there are free nodes there, all of operators the route
    /// already uses.
    pub only_same_operator: bool,
}

/// Stars to go around: a node that did not carry traffic, or a Control Plane
/// that did not admit or stopped acknowledging. The latest is last.
#[derive(Debug, Clone, Default)]
pub struct Avoid(Vec<StarId>);

impl Avoid {
    /// Adds `star` as the latest.
    pub fn add(&mut self, star: StarId) {
        self.0.retain(|s| *s != star);
        self.0.push(star);
    }

    /// The stars, the latest last.
    pub fn iter(&self) -> impl Iterator<Item = StarId> {
        self.0.iter().copied()
    }

    /// How late `o` should be taken: 0 if it is not to be avoided, else more
    /// the later its node or its Control Plane failed.
    fn rank(&self, o: &Offered) -> usize {
        let failed = |star| {
            self.0
                .iter()
                .position(|s| *s == star)
                .map_or(0, |at| at + 1)
        };
        failed(o.node).max(failed(o.cp))
    }
}

impl Extend<StarId> for Avoid {
    fn extend<I: IntoIterator<Item = StarId>>(&mut self, stars: I) {
        stars.into_iter().for_each(|star| self.add(star));
    }
}

impl FromIterator<StarId> for Avoid {
    fn from_iter<I: IntoIterator<Item = StarId>>(stars: I) -> Self {
        let mut avoid = Self::default();
        avoid.extend(stars);
        avoid
    }
}

/// The nodes for `wanted`, the least loaded that fit. A node that `avoid`
/// names, or whose Control Plane it names, is taken only when nothing else
/// fits, and the one that failed longest ago first.
///
/// # Errors
///
/// Returns the [`Gap`] that stopped it.
pub fn choose(wanted: &Wanted, offered: &[Offered], avoid: &Avoid) -> Result<Vec<Pick>, Gap> {
    let mut order: Vec<&Offered> = offered.iter().collect();
    // Shuffled first, so nodes that rank the same take turns.
    order.shuffle(&mut rand::rng());
    order.sort_by_key(|o| (avoid.rank(o), rank(o.load)));

    let mut route = Vec::new();
    let mut deepest = 0;
    if fill(wanted, &order, &mut route, &mut deepest) {
        return Ok(route
            .iter()
            .map(|o| Pick {
                cp: o.cp,
                node: o.node,
            })
            .collect());
    }
    let country = wanted.hops.get(deepest).copied().flatten();
    let in_country = |o: &&&Offered| country.is_none() || o.country == country;
    Err(Gap {
        hop: u8::try_from(deepest + 1).unwrap_or(u8::MAX),
        country: country.map(|c| c.as_str().to_owned()),
        only_same_operator: !wanted.same_operator && order.iter().any(|o| in_country(&o)),
    })
}

/// Whether a route for `wanted` could begin at a node other than `entry` that
/// `avoid` does not name.
#[must_use]
pub fn begins_elsewhere(
    wanted: &Wanted,
    offered: &[Offered],
    avoid: &Avoid,
    entry: StarId,
) -> bool {
    let country = wanted.hops.first().copied().flatten();
    offered.iter().any(|o| {
        o.node != entry && avoid.rank(o) == 0 && (country.is_none() || o.country == country)
    })
}

/// Load in steps of a tenth: closer than that is noise, and the shuffle
/// decides.
fn rank(load: f32) -> u8 {
    // Load is clamped to 0..=1 by the SDK.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "0..=10"
    )]
    let step = (load * 10.0).round() as u8;
    step
}

/// Fills the hops after `route` depth first; `deepest` is the furthest hop
/// that found nothing.
fn fill<'a>(
    wanted: &Wanted,
    order: &[&'a Offered],
    route: &mut Vec<&'a Offered>,
    deepest: &mut usize,
) -> bool {
    let hop = route.len();
    let Some(&country) = wanted.hops.get(hop) else {
        return true;
    };
    for &o in order {
        let fits = (country.is_none() || o.country == country)
            && route.iter().all(|r| r.node != o.node)
            && (wanted.same_operator || route.iter().all(|r| apart(r, o)));
        if !fits {
            continue;
        }
        route.push(o);
        if fill(wanted, order, route, deepest) {
            return true;
        }
        route.pop();
    }
    *deepest = (*deepest).max(hop);
    false
}

/// Whether two hops are known to have no operator in common.
fn apart(a: &Offered, b: &Offered) -> bool {
    let (ours, theirs) = ([a.cp_owner, a.node_owner], [b.cp_owner, b.node_owner]);
    let known = |owners: [Option<Address>; 2]| owners.iter().all(Option::is_some);
    known(ours) && known(theirs) && !ours.iter().any(|o| theirs.contains(o))
}

/// Stars' owners, read once: an owner is fixed at registration.
#[derive(Debug, Default)]
pub struct Owners(Mutex<HashMap<StarId, Address>>);

impl Owners {
    fn known(&self, star: StarId) -> Option<Address> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&star)
            .copied()
    }

    /// Reads the owners of those of `stars` not known yet, in one request.
    /// One that cannot be read stays unknown.
    async fn learn<R, S>(&self, singula: &Singula<R, S>, stars: impl Iterator<Item = StarId>)
    where
        R: singula::chain::Rpc + 'static,
        S: singula::client::store::Store + 'static,
    {
        let mut unknown: Vec<StarId> = stars.filter(|s| self.known(*s).is_none()).collect();
        unknown.sort_unstable();
        unknown.dedup();
        let read = match singula.chain().stars(&unknown).await {
            Ok(read) => read,
            Err(e) => {
                tracing::warn!("cannot read who runs the nodes: {e}");
                return;
            }
        };
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(read.into_iter().flatten().map(|star| (star.id, star.owner)));
    }
}

/// Every node the Control Planes `cps` hold and can serve now, and with
/// `owners` who runs them. A Control Plane that does not answer in time —
/// within [`LIST_GRACE`] of the first that offered a node — is left out.
pub async fn survey<R, S>(
    singula: &Singula<R, S>,
    owners: Option<&Owners>,
    cps: &[StarId],
) -> Vec<Offered>
where
    R: singula::chain::Rpc + 'static,
    S: singula::client::store::Store + 'static,
{
    let mut lists = JoinSet::new();
    for &cp in cps {
        let singula = singula.clone();
        lists.spawn(async move {
            let client = singula.control_plane(cp).await.ok()?;
            let nodes = tokio::time::timeout(LIST_TIMEOUT, client.list_nodes())
                .await
                .ok()?
                .ok()?;
            Some((cp, nodes))
        });
    }
    let mut offered = Vec::new();
    let mut until = None;
    loop {
        let next = match until {
            None => lists.join_next().await,
            Some(until) => match tokio::time::timeout_at(until, lists.join_next()).await {
                Ok(next) => next,
                Err(_) => break,
            },
        };
        let Some(listed) = next else {
            break;
        };
        let Ok(Some((cp, nodes))) = listed else {
            continue;
        };
        offered.extend(nodes.into_iter().filter(|n| n.available).map(|n| Offered {
            cp,
            cp_owner: None,
            node: n.star,
            country: n.country,
            load: n.load,
            node_owner: None,
        }));
        if until.is_none() && !offered.is_empty() {
            until = Some(tokio::time::Instant::now() + LIST_GRACE);
        }
    }
    if let Some(owners) = owners {
        owners
            .learn(singula, offered.iter().flat_map(|o| [o.cp, o.node]))
            .await;
        for o in &mut offered {
            (o.cp_owner, o.node_owner) = (owners.known(o.cp), owners.known(o.node));
        }
    }
    offered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::unnecessary_wraps, reason = "as `Wanted` holds it")]
    fn country(c: &str) -> Option<Country> {
        Some(c.parse().unwrap())
    }

    /// Node `node` in `c`, held by CP `cp`; owners by number.
    fn offered(cp: u64, cp_owner: u8, node: u64, node_owner: u8, c: &str, load: f32) -> Offered {
        Offered {
            cp: StarId(cp),
            cp_owner: Some(Address([cp_owner; 20])),
            node: StarId(node),
            country: country(c),
            load,
            node_owner: Some(Address([node_owner; 20])),
        }
    }

    fn wanted(hops: &[Option<&str>], same_operator: bool) -> Wanted {
        Wanted {
            hops: hops.iter().map(|c| c.and_then(country)).collect(),
            same_operator,
        }
    }

    fn nodes(route: &[Pick]) -> Vec<u64> {
        route.iter().map(|p| p.node.0).collect()
    }

    #[test]
    fn each_hop_in_its_country_with_its_own_operator() {
        let offered = [
            offered(1, 1, 10, 1, "DE", 0.1),
            offered(2, 2, 20, 2, "NL", 0.1),
            offered(2, 2, 21, 2, "DE", 0.0),
        ];
        let route = choose(
            &wanted(&[Some("DE"), Some("NL")], false),
            &offered,
            &Avoid::default(),
        );
        // 21 is less loaded, but shares operator 2 with the only Dutch node.
        assert_eq!(nodes(&route.unwrap()), [10, 20]);
    }

    #[test]
    fn a_control_planes_owner_is_an_operator_too() {
        // Different node owners, one Control Plane owner.
        let offered = [
            offered(1, 9, 10, 1, "DE", 0.0),
            offered(2, 9, 20, 2, "NL", 0.0),
        ];
        let gap = choose(&wanted(&[None, None], false), &offered, &Avoid::default()).unwrap_err();
        assert_eq!(gap.hop, 2);
        assert!(gap.only_same_operator);
        assert!(choose(&wanted(&[None, None], true), &offered, &Avoid::default()).is_ok());
    }

    #[test]
    fn never_the_same_node_twice() {
        let offered = [offered(1, 1, 10, 1, "DE", 0.0)];
        let gap = choose(&wanted(&[None, None], true), &offered, &Avoid::default()).unwrap_err();
        assert_eq!(gap.hop, 2);
    }

    #[test]
    fn says_which_hop_has_nothing() {
        let offered = [
            offered(1, 1, 10, 1, "DE", 0.0),
            offered(2, 2, 20, 2, "DE", 0.0),
        ];
        let gap = choose(
            &wanted(&[Some("DE"), None, Some("JP")], false),
            &offered,
            &Avoid::default(),
        )
        .unwrap_err();
        assert_eq!(gap.hop, 3);
        assert_eq!(gap.country.as_deref(), Some("JP"));
        assert!(!gap.only_same_operator, "there is nothing in Japan at all");
    }

    #[test]
    fn backtracks_when_a_greedy_entry_blocks_the_exit() {
        // The least loaded entry, 11, is the only Dutch node's operator.
        let offered = [
            offered(1, 1, 11, 2, "DE", 0.0),
            offered(1, 1, 10, 1, "DE", 0.5),
            offered(3, 3, 20, 2, "NL", 0.0),
        ];
        let route = choose(
            &wanted(&[Some("DE"), Some("NL")], false),
            &offered,
            &Avoid::default(),
        );
        assert_eq!(nodes(&route.unwrap()), [10, 20]);
    }

    #[test]
    fn failed_nodes_go_last_but_still_count() {
        let offered = [
            offered(1, 1, 10, 1, "DE", 0.0),
            offered(2, 2, 20, 2, "DE", 0.9),
        ];
        let avoid = Avoid::from_iter([StarId(10)]);
        let route = choose(&wanted(&[None], false), &offered, &avoid).unwrap();
        assert_eq!(nodes(&route), [20]);
        let avoid = Avoid::from_iter([StarId(10), StarId(20)]);
        let route = choose(&wanted(&[None], false), &offered, &avoid).unwrap();
        assert_eq!(nodes(&route), [10], "the one that failed longest ago");
    }

    #[test]
    fn another_entry_is_one_in_the_country_that_has_not_failed() {
        let offered = [
            offered(1, 1, 10, 1, "NL", 0.0),
            offered(1, 1, 6, 1, "NL", 0.0),
            offered(1, 1, 7, 1, "DE", 0.0),
        ];
        let elsewhere = |country: Option<&str>, failed: &[u64]| {
            let avoid = failed.iter().copied().map(StarId).collect();
            begins_elsewhere(&wanted(&[country], false), &offered, &avoid, StarId(6))
        };
        assert!(elsewhere(Some("NL"), &[]));
        assert!(!elsewhere(Some("NL"), &[10]));
        assert!(elsewhere(None, &[10]));
        assert!(!elsewhere(Some("JP"), &[]));
    }

    #[test]
    fn a_failed_control_planes_nodes_go_last() {
        // Control Plane 1 stopped acknowledging; its node is the least loaded.
        let offered = [
            offered(1, 1, 10, 1, "DE", 0.0),
            offered(2, 2, 20, 2, "DE", 0.9),
        ];
        let avoid = Avoid::from_iter([StarId(1)]);
        let route = choose(&wanted(&[None], false), &offered, &avoid).unwrap();
        assert_eq!(nodes(&route), [20]);
    }
}
