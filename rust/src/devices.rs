use std::collections::HashMap;

use crate::types::{ConnectionRow, LeaseRow};

#[derive(Clone, Debug, Default)]
pub struct DeviceAggregate {
    pub ip: String,
    pub name: Option<String>,
    pub mac: Option<String>,
    pub connections: usize,
    pub rx_bps: f64,
    pub tx_bps: f64,
    pub bytes: f64,
    pub top_destinations: Vec<String>,
}

pub fn is_private_ip(ip: &str) -> bool {
    let p: Vec<&str> = ip.split('.').collect();
    if p.len() != 4 {
        let l = ip.to_ascii_lowercase();
        return l.starts_with("fc") || l.starts_with("fd") || l.starts_with("fe80");
    }
    let n: Vec<u32> = p.iter().map(|x| x.parse().unwrap_or(999)).collect();
    n[0] == 10
        || (n[0] == 172 && (16..=31).contains(&n[1]))
        || (n[0] == 192 && n[1] == 168)
        || (n[0] == 100 && (64..=127).contains(&n[1]))
        || (n[0] == 169 && n[1] == 254)
}

/// Groups connections by source IP to show which devices are using the network.
pub fn aggregate_devices<'a>(rows: impl IntoIterator<Item = &'a ConnectionRow>, leases: &[LeaseRow]) -> Vec<DeviceAggregate> {
    let lease_by_ip: HashMap<&str, &LeaseRow> = leases.iter().map(|l| (l.address.as_str(), l)).collect();
    let mut order: Vec<String> = Vec::new();
    let mut map: HashMap<String, (DeviceAggregate, HashMap<String, f64>)> = HashMap::new();
    for r in rows {
        let entry = map.entry(r.src_address.clone()).or_insert_with(|| {
            order.push(r.src_address.clone());
            (
                DeviceAggregate {
                    ip: r.src_address.clone(),
                    name: r.src_name.clone(),
                    mac: lease_by_ip.get(r.src_address.as_str()).map(|l| l.mac.clone()),
                    ..Default::default()
                },
                HashMap::new(),
            )
        });
        let d = &mut entry.0;
        d.connections += 1;
        d.rx_bps += r.rx_bps;
        d.tx_bps += r.tx_bps;
        d.bytes += r.rx_bytes + r.tx_bytes;
        let dn = r.dst_name.clone().unwrap_or_else(|| r.dst_address.clone());
        *entry.1.entry(dn).or_insert(0.0) += r.rx_bytes + r.tx_bytes + 1.0;
    }
    order
        .into_iter()
        .map(|ip| {
            let (mut d, dst) = map.remove(&ip).unwrap();
            let mut v: Vec<(String, f64)> = dst.into_iter().collect();
            v.sort_by(|a, b| b.1.total_cmp(&a.1));
            d.top_destinations = v.into_iter().take(3).map(|e| e.0).collect();
            d
        })
        .collect()
}
