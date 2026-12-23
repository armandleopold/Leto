//! The networks this PC is on, as Windows' firewall sees them: which count
//! as public, where nothing reaches Leto's service, and which are tunnels
//! of WireGuard, that Windows counts as public too and Leto lets through
//! apart (`service::let_tunnels_through`).
//!
//! Elsewhere than on Windows there is nothing of the kind: `look` finds
//! nothing.

use std::io;

/// A network Windows counts as public.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    /// What Windows knows it by.
    pub id: String,
    /// The name the person reads in Windows' settings.
    pub name: String,
}

/// The network card a tunnel shows up as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tunnel {
    /// What Windows knows it by: another one each time the tunnel changes.
    pub id: String,
    /// The name of the tunnel, by which the firewall is told of it.
    pub name: String,
}

/// What the PC is on at this moment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Networks {
    /// Those that count as public, among those that lead somewhere: the
    /// ones programs make between themselves are nobody's concern.
    pub public: Vec<Network>,
    pub tunnels: Vec<Tunnel>,
}

/// A network card, as Windows describes it.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone)]
struct Card {
    id: String,
    name: String,
    /// What its driver calls it.
    description: String,
    /// Whether it leads to other networks.
    gateway: bool,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Card {
    /// Whether it is a tunnel of WireGuard: its driver names it so, in any
    /// language (`WireGuard Tunnel`).
    fn is_tunnel(&self) -> bool {
        self.description.starts_with("WireGuard")
    }
}

/// Puts together the `cards` of the PC and the public networks, each with
/// the card that leads to it.
#[cfg_attr(not(windows), allow(dead_code))]
fn sort(cards: &[Card], public: Vec<(String, Network)>) -> Networks {
    let mut sorted = Networks::default();
    for (card, network) in public {
        let leads = cards.iter().any(|other| {
            other.id.eq_ignore_ascii_case(&card) && other.gateway && !other.is_tunnel()
        });
        // One reached by cable and by Wi-Fi is said once.
        if leads && !sorted.public.contains(&network) {
            sorted.public.push(network);
        }
    }
    let tunnels = cards.iter().filter(|card| card.is_tunnel());
    sorted.tunnels =
        tunnels.map(|card| Tunnel { id: card.id.clone(), name: card.name.clone() }).collect();
    sorted
}

/// The networks of the PC.
///
/// # Errors
///
/// When Windows does not say.
pub fn look() -> io::Result<Networks> {
    #[cfg(windows)]
    return Ok(sort(&windows_only::cards()?, windows_only::public()?));
    #[cfg(not(windows))]
    Ok(Networks::default())
}

/// Has Windows count the public network known as `id` as a private one. An
/// administrator does it. Returns whether there was such a network.
///
/// # Errors
///
/// When Windows refuses.
pub fn make_private(id: &str) -> io::Result<bool> {
    #[cfg(windows)]
    return windows_only::make_private(id);
    #[cfg(not(windows))]
    {
        let _ = id;
        Ok(false)
    }
}

#[cfg(windows)]
pub(crate) mod windows_only {
    use std::{io, path::Path, ptr};

    use windows::{
        Win32::{
            Foundation::VARIANT_TRUE,
            NetworkManagement::WindowsFirewall::{
                INetFwPolicy2, INetFwRule, NET_FW_ACTION_ALLOW, NET_FW_PROFILE2_ALL,
                NET_FW_RULE_DIR_IN, NetFwPolicy2, NetFwRule,
            },
            Networking::NetworkListManager::{
                INetwork, INetworkListManager, NLM_NETWORK_CATEGORY_PRIVATE,
                NLM_NETWORK_CATEGORY_PUBLIC, NetworkListManager,
            },
            System::{
                Com::{
                    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                    CoUninitialize,
                },
                Ole::{SafeArrayCreateVector, SafeArrayDestroy, SafeArrayPutElement},
                Variant::{
                    VARENUM, VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_ARRAY, VT_VARIANT,
                },
            },
        },
        core::{BSTR, GUID, Interface},
    };
    use windows_sys::Win32::{
        Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA},
        NetworkManagement::IpHelper::{
            GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
            GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
        },
        Networking::WinSock::AF_UNSPEC,
    };

    use super::{Card, Network, Tunnel};

    /// Windows' objects, for this thread and as long as it is kept.
    struct Objects(bool);

    impl Objects {
        fn new() -> Self {
            // SAFETY: undone below, on the same thread, when it worked.
            Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
        }

        fn make<T: Interface>(&self, class: &GUID) -> io::Result<T> {
            // SAFETY: Windows' own classes, on a thread that may use them.
            Ok(unsafe { CoCreateInstance(class, None, CLSCTX_ALL) }?)
        }
    }

    impl Drop for Objects {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: once for the call that worked. What was made is
                // gone: it was made after this one, and is dropped before.
                unsafe { CoUninitialize() };
            }
        }
    }

    fn text(written: *const u16) -> String {
        if written.is_null() {
            return String::new();
        }
        // SAFETY: a string Windows made, which ends with a zero.
        let length = (0..).take_while(|&at| unsafe { *written.add(at) } != 0).count();
        // SAFETY: as many letters as were counted.
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(written, length) })
    }

    fn written(id: GUID) -> String {
        format!("{{{id:?}}}")
    }

    /// The network cards of the PC.
    pub(super) fn cards() -> io::Result<Vec<Card>> {
        let flags = GAA_FLAG_INCLUDE_GATEWAYS
            | GAA_FLAG_SKIP_ANYCAST
            | GAA_FLAG_SKIP_MULTICAST
            | GAA_FLAG_SKIP_DNS_SERVER;
        // In numbers of eight bytes, for the list to lie as it has to.
        let mut buffer = vec![0u64; 4096];
        for _ in 0..4 {
            let mut size = u32::try_from(buffer.len() * 8).unwrap_or(u32::MAX);
            let first = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
            // SAFETY: room for as many bytes as are said.
            let said = unsafe {
                GetAdaptersAddresses(u32::from(AF_UNSPEC), flags, ptr::null(), first, &mut size)
            };
            match said {
                0 => {
                    let mut cards = Vec::new();
                    let mut next = first.cast_const();
                    // SAFETY: a list Windows made in the buffer, which is
                    // kept until it is read, and ends with a null.
                    while let Some(card) = unsafe { next.as_ref() } {
                        cards.push(Card {
                            id: text_of_bytes(card.AdapterName),
                            name: text(card.FriendlyName),
                            description: text(card.Description),
                            gateway: !card.FirstGatewayAddress.is_null(),
                        });
                        next = card.Next;
                    }
                    return Ok(cards);
                }
                ERROR_NO_DATA => return Ok(Vec::new()),
                // It grew since it was asked for.
                ERROR_BUFFER_OVERFLOW => buffer.resize(size as usize / 8 + 512, 0),
                error => return Err(io::Error::from_raw_os_error(error.cast_signed())),
            }
        }
        Err(io::Error::other("the network cards keep changing"))
    }

    fn text_of_bytes(written: *const u8) -> String {
        if written.is_null() {
            return String::new();
        }
        // SAFETY: a string Windows made, which ends with a zero.
        unsafe { std::ffi::CStr::from_ptr(written.cast()) }.to_string_lossy().into_owned()
    }

    /// The networks the PC is on that count as public, each with the card
    /// that leads to it.
    fn public_networks(objects: &Objects) -> io::Result<Vec<(String, INetwork)>> {
        let manager: INetworkListManager = objects.make(&NetworkListManager)?;
        let mut found = Vec::new();
        // SAFETY: objects Windows made, used as it says.
        unsafe {
            let connections = manager.GetNetworkConnections()?;
            loop {
                let mut one = [None];
                let mut count = 0;
                connections.Next(&mut one, Some(&mut count))?;
                let [Some(connection)] = one else { break };
                let network = connection.GetNetwork()?;
                if network.GetCategory()? == NLM_NETWORK_CATEGORY_PUBLIC {
                    found.push((written(connection.GetAdapterId()?), network));
                }
            }
        }
        Ok(found)
    }

    pub(super) fn public() -> io::Result<Vec<(String, Network)>> {
        let objects = Objects::new();
        public_networks(&objects)?
            .into_iter()
            .map(|(card, network)| {
                // SAFETY: an object Windows made.
                let (id, name) = unsafe { (network.GetNetworkId()?, network.GetName()?) };
                Ok((card, Network { id: written(id), name: name.to_string() }))
            })
            .collect()
    }

    pub(super) fn make_private(id: &str) -> io::Result<bool> {
        let objects = Objects::new();
        for (_, network) in public_networks(&objects)? {
            // SAFETY: an object Windows made.
            unsafe {
                if written(network.GetNetworkId()?) == id {
                    network.SetCategory(NLM_NETWORK_CATEGORY_PRIVATE)?;
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Has the firewall let devices reach `program` through `tunnels`, by a
    /// rule known as `name`, in place of the one there was. `netsh` knows
    /// no rule for one card.
    pub fn let_through(name: &str, program: &Path, tunnels: &[Tunnel]) -> io::Result<()> {
        let objects = Objects::new();
        let policy: INetFwPolicy2 = objects.make(&NetFwPolicy2)?;
        let name = BSTR::from(name);
        // SAFETY: objects Windows made, given strings of its own kind.
        unsafe {
            let rules = policy.Rules()?;
            // There may be none.
            let _ = rules.Remove(&name);
            if tunnels.is_empty() {
                return Ok(());
            }
            let rule: INetFwRule = objects.make(&NetFwRule)?;
            rule.SetName(&name)?;
            rule.SetApplicationName(&BSTR::from(program.display().to_string()))?;
            rule.SetDirection(NET_FW_RULE_DIR_IN)?;
            // Before anything opens: never for every card.
            rule.SetInterfaces(&names(tunnels)?)?;
            rule.SetProfiles(NET_FW_PROFILE2_ALL.0)?;
            rule.SetAction(NET_FW_ACTION_ALLOW)?;
            rule.SetEnabled(VARIANT_TRUE)?;
            rules.Add(&rule)?;
        }
        Ok(())
    }

    /// The names of `tunnels`, as the firewall takes them: a list of values,
    /// each a string.
    fn names(tunnels: &[Tunnel]) -> io::Result<VARIANT> {
        let count = u32::try_from(tunnels.len()).map_err(io::Error::other)?;
        // SAFETY: a list of as many values as are put in it below.
        let list = unsafe { SafeArrayCreateVector(VT_VARIANT, 0, count) };
        if list.is_null() {
            return Err(io::ErrorKind::OutOfMemory.into());
        }
        for (at, tunnel) in (0..).zip(tunnels) {
            let name = VARIANT::from(tunnel.name.as_str());
            // SAFETY: within the list, which takes a copy.
            if let Err(error) = unsafe { SafeArrayPutElement(list, &at, (&raw const name).cast()) }
            {
                // SAFETY: made above, and given to nobody.
                let _ = unsafe { SafeArrayDestroy(list) };
                return Err(error.into());
            }
        }
        // The list goes with the value, which frees it.
        Ok(VARIANT {
            Anonymous: VARIANT_0 {
                Anonymous: std::mem::ManuallyDrop::new(VARIANT_0_0 {
                    vt: VARENUM(VT_ARRAY.0 | VT_VARIANT.0),
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: VARIANT_0_0_0 { parray: list },
                }),
            },
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn windows_says_what_the_pc_is_on() {
            let cards = cards().expect("the cards");
            assert!(cards.iter().all(|card| card.id.starts_with('{')), "{cards:?}");
            assert!(!cards.is_empty());
            public().expect("the networks");
            assert!(!make_private("{no such network}").expect("asked"));
        }

        /// Changes the firewall, for a program that does not exist and for a
        /// moment: only on a runner, where it is an administrator's.
        #[test]
        fn a_rule_is_for_the_cards_it_names_and_goes_when_there_are_none() {
            if std::env::var_os("CI").is_none() {
                return;
            }
            const NAME: &str = "Leto (test of a rule)";
            let program = Path::new(r"C:\no\such\leto.exe");
            let card = cards()
                .expect("the cards")
                .into_iter()
                .find(|card| card.gateway)
                .expect("a card that leads somewhere");
            let tunnel = Tunnel { id: card.id, name: card.name };
            let rule = || {
                let objects = Objects::new();
                let policy: INetFwPolicy2 = objects.make(&NetFwPolicy2).expect("the firewall");
                // SAFETY: objects Windows made.
                unsafe {
                    let rule = policy.Rules().expect("its rules").Item(&BSTR::from(NAME)).ok()?;
                    let interfaces = rule.Interfaces().expect("the cards of the rule");
                    // A rule for every card has none.
                    let vt = interfaces.Anonymous.Anonymous.vt;
                    Some((vt.0 & VT_ARRAY.0 != 0, rule.Profiles().expect("its profiles")))
                }
            };
            // Twice: the second takes the place of the first.
            for _ in 0..2 {
                let_through(NAME, program, std::slice::from_ref(&tunnel)).expect("the rule");
                let (named, _) = rule().expect("the rule is there");
                assert!(named, "the rule is for every card");
            }
            let_through(NAME, program, &[]).expect("no rule");
            assert!(rule().is_none(), "the rule stays");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(id: &str, description: &str, gateway: bool) -> Card {
        Card {
            id: id.to_owned(),
            name: format!("card {id}"),
            description: description.to_owned(),
            gateway,
        }
    }

    fn network(name: &str) -> Network {
        Network { id: format!("{{{name}}}"), name: name.to_owned() }
    }

    #[test]
    fn only_a_public_network_that_leads_somewhere_is_said() {
        let cards = [
            card("{A}", "Intel(R) Ethernet", true),
            card("{B}", "Intel(R) Wi-Fi", true),
            card("{C}", "Hyper-V Virtual Ethernet Adapter", false),
            card("{D}", "WireGuard Tunnel", true),
        ];
        let public = [("{a}", "home"), ("{B}", "home"), ("{C}", "inside"), ("{D}", "tunnel")];
        let public = public.map(|(card, name)| (card.to_owned(), network(name)));
        let networks = sort(&cards, public.to_vec());
        assert_eq!(networks.public, [network("home")]);
        let tunnel = Tunnel { id: "{D}".to_owned(), name: "card {D}".to_owned() };
        assert_eq!(networks.tunnels, [tunnel]);
    }

    #[test]
    fn only_a_card_of_wireguard_is_a_tunnel() {
        assert!(card("{A}", "WireGuard Tunnel #2", false).is_tunnel());
        assert!(!card("{A}", "TAP-Windows Adapter V9", false).is_tunnel());
        assert!(!card("{A}", "My WireGuard", false).is_tunnel());
    }
}
