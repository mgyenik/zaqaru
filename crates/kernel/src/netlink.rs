//! Read-only route-netlink discovery of the guest's IPv4 loopback interface.
//! This is namespace metadata, not host networking or a routing control plane.
use crate::errno::Errno;
use std::collections::VecDeque;

#[derive(Clone, Debug, Default)]
pub(crate) struct Netlink {
    pub port: u32,
    pub bound: bool,
    pub replies: VecDeque<Vec<u8>>,
}

fn attribute(into: &mut Vec<u8>, kind: u16, data: &[u8]) {
    into.extend_from_slice(&((data.len() + 4) as u16).to_le_bytes());
    into.extend_from_slice(&kind.to_le_bytes());
    into.extend_from_slice(data);
    into.resize((into.len() + 3) & !3, 0);
}
fn message(kind: u16, flags: u16, seq: u32, port: u32, payload: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&((16 + payload.len()) as u32).to_le_bytes());
    bytes.extend_from_slice(&kind.to_le_bytes());
    bytes.extend_from_slice(&flags.to_le_bytes());
    bytes.extend_from_slice(&seq.to_le_bytes());
    bytes.extend_from_slice(&port.to_le_bytes());
    bytes.extend_from_slice(payload);
    bytes.resize((bytes.len() + 3) & !3, 0);
    bytes
}
impl Netlink {
    fn request(&mut self, bytes: &[u8]) -> Result<(), Errno> {
        if bytes.len() < 17
            || !(17..=bytes.len())
                .contains(&(u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize))
        {
            return Err(Errno::Invalid);
        }
        if self.replies.len() >= 64 {
            return Err(Errno::TryAgain);
        }
        let kind = u16::from_le_bytes(bytes[4..6].try_into().unwrap());
        let flags = u16::from_le_bytes(bytes[6..8].try_into().unwrap());
        let seq = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
        let mut payload = Vec::new();
        let mut reply = if flags & 0x301 == 0x301 && matches!(kind, 18 | 22) {
            // AF_UNSPEC or the relevant family. A filtered-out family has an
            // empty multipart dump, rather than an invented IPv6 interface.
            if bytes[16] != 0 && bytes[16] != if kind == 18 { 17 } else { 2 } {
                Vec::new()
            } else if kind == 18 {
                // RTM_GETLINK -> RTM_NEWLINK
                payload.extend_from_slice(&[0, 0]);
                payload.extend_from_slice(&772u16.to_le_bytes()); // ARPHRD_LOOPBACK
                payload.extend_from_slice(&1u32.to_le_bytes());
                payload.extend_from_slice(&0x49u32.to_le_bytes()); // UP | LOOPBACK | RUNNING
                payload.extend_from_slice(&0u32.to_le_bytes());
                attribute(&mut payload, 3, b"lo\0");
                attribute(&mut payload, 1, &[0; 6]);
                attribute(&mut payload, 2, &[0; 6]);
                attribute(&mut payload, 4, &65536u32.to_le_bytes());
                message(16, 2, seq, self.port, &payload)
            } else {
                // RTM_GETADDR -> RTM_NEWADDR
                payload.extend_from_slice(&[2, 8, 128, 254]); // IPv4 /8, permanent, host scope
                payload.extend_from_slice(&1u32.to_le_bytes());
                attribute(&mut payload, 1, &[127, 0, 0, 1]);
                attribute(&mut payload, 2, &[127, 0, 0, 1]);
                attribute(&mut payload, 3, b"lo\0");
                message(20, 2, seq, self.port, &payload)
            }
        } else {
            payload.extend_from_slice(&(-95i32).to_le_bytes()); // EOPNOTSUPP
            payload.extend_from_slice(&bytes[..16]);
            self.replies
                .push_back(message(2, 0, seq, self.port, &payload));
            return Ok(());
        };
        reply.extend(message(3, 2, seq, self.port, &0i32.to_le_bytes()));
        self.replies.push_back(reply);
        Ok(())
    }
}

impl<S: crate::abi::Store, M: crate::machine::Machine> crate::syscall::Kernel<'_, S, M> {
    pub(crate) fn netlink_socket(&self, fd: i32) -> Option<u32> {
        let id = self.socket_of(fd)?;
        self.sockets.borrow().get(id)?.netlink.as_ref()?;
        Some(id)
    }
    pub(crate) fn netlink_bind(&mut self, id: u32, at: u64, length: u64) -> Result<(), Errno> {
        let requested = self.netlink_destination(at, length)?;
        let chosen = if requested == 0 {
            self.netlink_free_port()?
        } else {
            requested
        };
        let mut sockets = self.sockets.borrow_mut();
        if requested != 0
            && sockets.all().any(|(_, socket)| {
                socket
                    .netlink
                    .as_ref()
                    .is_some_and(|n| n.bound && n.port == requested)
            })
        {
            return Err(Errno::AddressInUse);
        }
        let net = sockets.get_mut(id).unwrap().netlink.as_mut().unwrap();
        if net.bound {
            return Err(Errno::Invalid);
        }
        // A private port-ID range avoids colliding with ordinary process IDs.
        net.port = chosen;
        net.bound = true;
        Ok(())
    }
    fn netlink_free_port(&self) -> Result<u32, Errno> {
        let sockets = self.sockets.borrow();
        (0x8000_0000..=u32::MAX)
            .find(|port| {
                !sockets.all().any(|(_, socket)| {
                    socket
                        .netlink
                        .as_ref()
                        .is_some_and(|net| net.bound && net.port == *port)
                })
            })
            .ok_or(Errno::AddressInUse)
    }
    fn netlink_destination(&self, at: u64, length: u64) -> Result<u32, Errno> {
        if length < 12 {
            return Err(Errno::Invalid);
        }
        let mut bytes = [0; 12];
        self.pages.read(at, &mut bytes).map_err(|_| Errno::Fault)?;
        if u16::from_le_bytes(bytes[..2].try_into().unwrap()) != 16 {
            return Err(Errno::Invalid);
        }
        if bytes[8..12] != [0; 4] {
            return Err(Errno::NotSupported);
        }
        Ok(u32::from_le_bytes(bytes[4..8].try_into().unwrap()))
    }
    pub(crate) fn netlink_address(
        &mut self,
        at: u64,
        length_at: u64,
        port: u32,
    ) -> Result<(), Errno> {
        if at == 0 {
            return Ok(());
        }
        let mut size = [0; 4];
        self.pages
            .read(length_at, &mut size)
            .map_err(|_| Errno::Fault)?;
        let mut address = [0; 12];
        address[..2].copy_from_slice(&16u16.to_le_bytes());
        address[4..8].copy_from_slice(&port.to_le_bytes());
        let kept = (u32::from_le_bytes(size) as usize).min(12);
        self.pages
            .write(at, &address[..kept])
            .map_err(|_| Errno::Fault)?;
        self.pages
            .write(length_at, &12u32.to_le_bytes())
            .map_err(|_| Errno::Fault)
    }
    pub(crate) fn netlink_transfer(
        &mut self,
        id: u32,
        sending: bool,
        vectors: &[(u64, u64)],
        flags: i32,
        address: u64,
        address_length: u64,
    ) -> Result<(i64, bool), Errno> {
        let capacity = vectors
            .iter()
            .try_fold(0u64, |n, (_, len)| n.checked_add(*len))
            .ok_or(Errno::Invalid)?;
        if capacity > 1024 * 1024 {
            return Err(Errno::Invalid);
        }
        if sending {
            if address != 0 && self.netlink_destination(address, address_length)? != 0 {
                return Err(Errno::NotSupported);
            }
            let mut bytes = vec![0; capacity as usize];
            let mut at = 0;
            for &(base, length) in vectors {
                self.pages
                    .read(base, &mut bytes[at..at + length as usize])
                    .map_err(|_| Errno::Fault)?;
                at += length as usize;
            }
            let chosen = self.netlink_free_port()?;
            let mut sockets = self.sockets.borrow_mut();
            let net = sockets.get_mut(id).unwrap().netlink.as_mut().unwrap();
            if !net.bound {
                net.port = chosen;
                net.bound = true;
            }
            net.request(&bytes)?;
            Ok((capacity as i64, false))
        } else {
            let bytes = self
                .sockets
                .borrow()
                .get(id)
                .unwrap()
                .netlink
                .as_ref()
                .unwrap()
                .replies
                .front()
                .cloned()
                .ok_or(Errno::TryAgain)?;
            let mut at = 0;
            for &(base, length) in vectors {
                let count = (length as usize).min(bytes.len() - at);
                self.pages
                    .write(base, &bytes[at..at + count])
                    .map_err(|_| Errno::Fault)?;
                at += count;
            }
            self.netlink_address(address, address_length, 0)?;
            if flags & 2 == 0 {
                self.sockets
                    .borrow_mut()
                    .get_mut(id)
                    .unwrap()
                    .netlink
                    .as_mut()
                    .unwrap()
                    .replies
                    .pop_front();
            }
            Ok((
                if flags & 32 != 0 { bytes.len() } else { at } as i64,
                at < bytes.len(),
            ))
        }
    }
}
