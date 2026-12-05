//! User-mode NAT network for the emulated KSZ8851SNL Ethernet port.
//!
//! The guest's Ethernet frames are terminated inside the emulator process, in
//! the style of QEMU's `-netdev user` (slirp): no TAP device, no bridge helper,
//! no raw sockets and no administrator rights, on Linux and Windows alike.
//!
//! Virtual network (fixed):
//!
//! | address      | role                                                   |
//! |--------------|--------------------------------------------------------|
//! | 10.0.2.2     | gateway, DHCP server, DNS server; TCP/UDP to it reaches |
//! |              | the host's 127.0.0.1                                    |
//! | 10.0.2.15    | address leased to the radio                            |
//!
//! * Outbound TCP: the guest's connection is terminated by an in-process TCP
//!   stack (smoltcp, "any IP" mode) and re-opened as an ordinary host socket.
//! * Outbound UDP: per-flow host UDP sockets (NAT).
//! * DNS (UDP 53 to the gateway): A queries are answered with the host
//!   resolver (`getaddrinfo`), so the host's DNS configuration is used.
//! * DHCP: built-in server, leases 10.0.2.15.
//! * Inbound (port forwarding): host TCP/UDP ports are listened on and
//!   forwarded to the radio, e.g. `tcp:8080:80` makes the radio's web server
//!   reachable at `http://127.0.0.1:8080/`.
//!
//! ICMP to the outside world is not forwarded (needs privileges).

use anyhow::{anyhow, bail, Context, Result};
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::tcp;
use smoltcp::time::Instant as SInstant;
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpCidr, IpEndpoint, IpListenEndpoint};
use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::str::FromStr;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const GATEWAY_IP: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);
pub const GUEST_IP: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);
const NETMASK: Ipv4Addr = Ipv4Addr::new(255, 255, 255, 0);
const GATEWAY_MAC: [u8; 6] = [0x52, 0x55, 0x0A, 0x00, 0x02, 0x02];
const TCP_BUF: usize = 64 * 1024;
const UDP_IDLE: Duration = Duration::from_secs(120);
const MAX_GUEST_QUEUE: usize = 256;

// ---------------------------------------------------------------- config

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proto { Tcp, Udp }

/// Host port -> radio port forwarding rule.
#[derive(Debug, Clone)]
pub struct PortForward {
    pub proto: Proto,
    /// Host address/port to listen on (default address 127.0.0.1).
    pub host: SocketAddr,
    pub guest_port: u16,
}

impl FromStr for PortForward {
    type Err = anyhow::Error;
    /// Accepted forms (proto defaults to tcp, host address to 127.0.0.1):
    /// `8080:80`, `tcp:8080:80`, `udp:0.0.0.0:5353:53`,
    /// QEMU style `tcp::8080-:80`, `tcp:0.0.0.0:8080-10.0.2.15:80`.
    fn from_str(s: &str) -> Result<Self> {
        let s = s.trim();
        let (proto, rest) = match s.split_once(':') {
            Some((p, r)) if p.eq_ignore_ascii_case("tcp") => (Proto::Tcp, r),
            Some((p, r)) if p.eq_ignore_ascii_case("udp") => (Proto::Udp, r),
            _ => (Proto::Tcp, s),
        };
        let port = |p: &str| p.trim().parse::<u16>().map_err(|_| anyhow!("bad port '{}' in forward '{}'", p, s));
        let (haddr, hport, gport) = if let Some((l, r)) = rest.split_once('-') {
            let (ha, hp) = l.rsplit_once(':').unwrap_or(("", l));
            let gp = r.rsplit_once(':').map(|x| x.1).unwrap_or(r);
            (ha.to_string(), port(hp)?, port(gp)?)
        } else {
            let parts: Vec<&str> = rest.split(':').collect();
            match parts.as_slice() {
                [h, g] => (String::new(), port(h)?, port(g)?),
                [a, h, g] => (a.to_string(), port(h)?, port(g)?),
                _ => bail!("bad forward '{}': expected [tcp|udp:][hostaddr:]hostport:guestport", s),
            }
        };
        let ip: IpAddr = if haddr.is_empty() { Ipv4Addr::LOCALHOST.into() }
            else { haddr.parse().map_err(|_| anyhow!("bad host address '{}' in forward '{}'", haddr, s))? };
        if hport == 0 || gport == 0 { bail!("port 0 not allowed in forward '{}'", s); }
        Ok(PortForward { proto, host: SocketAddr::new(ip, hport), guest_port: gport })
    }
}

#[derive(Debug, Clone, Default)]
pub struct NetConfig {
    pub forwards: Vec<PortForward>,
    /// Log connections and DHCP/DNS activity.
    pub verbose: bool,
}

// ---------------------------------------------------------------- public handle

type Notify = Box<dyn Fn() + Send + Sync>;

/// Emulator side of the virtual network: frames in both directions.
pub struct NetBridge {
    to_net: Sender<Vec<u8>>,
    to_guest: Arc<Mutex<VecDeque<Vec<u8>>>>,
    notify: Arc<Mutex<Option<Notify>>>,
}

impl NetBridge {
    /// Bind the forwarded ports and start the network thread.
    pub fn start(cfg: NetConfig) -> Result<Self> {
        let mut tcp_fwd = Vec::new();
        let mut udp_fwd = Vec::new();
        for f in &cfg.forwards {
            match f.proto {
                Proto::Tcp => {
                    let l = TcpListener::bind(f.host).with_context(|| format!("net: cannot listen on tcp {}", f.host))?;
                    l.set_nonblocking(true)?;
                    tcp_fwd.push((l, f.guest_port));
                }
                Proto::Udp => {
                    let u = UdpSocket::bind(f.host).with_context(|| format!("net: cannot bind udp {}", f.host))?;
                    u.set_nonblocking(true)?;
                    udp_fwd.push(UdpFwd { sock: u, host_port: f.host.port(), guest_port: f.guest_port, peer: None });
                }
            }
            log::info!("net: forward {:?} {} -> {}:{}", f.proto, f.host, GUEST_IP, f.guest_port);
        }
        let (to_net, from_guest) = channel();
        let to_guest = Arc::new(Mutex::new(VecDeque::new()));
        let notify: Arc<Mutex<Option<Notify>>> = Arc::new(Mutex::new(None));
        let (tg, nt) = (to_guest.clone(), notify.clone());
        std::thread::Builder::new().name("metaemu-net".into()).spawn(move || {
            let mut st = Stack::new(cfg.verbose, tg, nt, tcp_fwd, udp_fwd);
            st.run(from_guest);
        })?;
        Ok(Self { to_net, to_guest, notify })
    }

    /// Frame transmitted by the radio (without FCS).
    pub fn send(&self, frame: Vec<u8>) { let _ = self.to_net.send(frame); }

    /// Next frame for the radio, if any.
    pub fn recv(&self) -> Option<Vec<u8>> { self.to_guest.lock().unwrap().pop_front() }

    /// Called (from the network thread) whenever frames become available.
    pub fn set_notify(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.notify.lock().unwrap() = Some(Box::new(f));
        if !self.to_guest.lock().unwrap().is_empty() { self.notify.lock().unwrap().as_ref().unwrap()(); }
    }
}

impl metaemu_core::peripherals::ksz8851::EthBackend for NetBridge {
    fn send(&self, frame: Vec<u8>) { NetBridge::send(self, frame) }
    fn recv(&self) -> Option<Vec<u8>> { NetBridge::recv(self) }
}

/// Start the user-mode network and plug it into the emulated Ethernet port
/// of `cpu` (cable connected). Fails if a forwarded port cannot be bound or
/// the board has no Ethernet chip.
pub fn attach(cpu: &metaemu_core::MetaCpu, cfg: NetConfig) -> Result<()> {
    let nb = Arc::new(NetBridge::start(cfg.clone())?);
    let kick = cpu.attach_ethernet(nb.clone()).ok_or_else(|| anyhow!("net: this board has no emulated Ethernet controller"))?;
    nb.set_notify(move || kick());
    println!("[NET] user-mode network (ethernet): radio {} gateway/DNS {} (host = {})", GUEST_IP, GATEWAY_IP, GATEWAY_IP);
    for f in &cfg.forwards {
        println!("[NET]   forward {} {} -> radio port {}", if f.proto == Proto::Tcp { "tcp" } else { "udp" }, f.host, f.guest_port);
    }
    Ok(())
}

/// Start the user-mode network and plug it into the emulated WiFi SDIO port
/// (sd8782) of `cpu`. Same virtual network as `attach`, just a different
/// transport. Fails if a forwarded port cannot be bound or the board has no
/// WiFi chip.
pub fn attach_wifi(cpu: &metaemu_core::MetaCpu, cfg: NetConfig) -> Result<()> {
    let nb = Arc::new(NetBridge::start(cfg.clone())?);
    let kick = cpu.attach_wifi(nb.clone()).ok_or_else(|| anyhow!("wifi: this board has no emulated WiFi controller"))?;
    nb.set_notify(move || kick());
    println!("[WIFI] user-mode network (sd8782 WiFi): radio {} gateway/DNS {} (host = {})", GUEST_IP, GATEWAY_IP, GATEWAY_IP);
    for f in &cfg.forwards {
        println!("[WIFI]   forward {} {} -> radio port {}", if f.proto == Proto::Tcp { "tcp" } else { "udp" }, f.host, f.guest_port);
    }
    Ok(())
}

// ---------------------------------------------------------------- smoltcp device

#[derive(Default)]
struct VDev { rx: VecDeque<Vec<u8>>, tx: Vec<Vec<u8>> }
struct VRx(Vec<u8>);
struct VTx<'a>(&'a mut Vec<Vec<u8>>);
impl RxToken for VRx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R { f(&self.0) }
}
impl TxToken for VTx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut b = vec![0; len];
        let r = f(&mut b);
        self.0.push(b);
        r
    }
}
impl Device for VDev {
    type RxToken<'a> = VRx;
    type TxToken<'a> = VTx<'a>;
    fn receive(&mut self, _: SInstant) -> Option<(VRx, VTx<'_>)> {
        let f = self.rx.pop_front()?;
        Some((VRx(f), VTx(&mut self.tx)))
    }
    fn transmit(&mut self, _: SInstant) -> Option<VTx<'_>> { Some(VTx(&mut self.tx)) }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ethernet;
        c.max_transmission_unit = 1514;
        c
    }
}

// ---------------------------------------------------------------- NAT state

struct TcpConn {
    handle: SocketHandle,
    /// Guest-side 4-tuple (guest ip, guest port, remote ip, remote port) for
    /// outbound connections; None for forwarded (inbound) ones.
    key: Option<(Ipv4Addr, u16, Ipv4Addr, u16)>,
    host: Option<TcpStream>,
    connecting: bool,
    to_host: Vec<u8>,
    host_eof: bool,
    host_wr_shut: bool,
    born: Instant,
    desc: String,
}

struct UdpNat { sock: UdpSocket, guest_port: u16, dst: SocketAddrV4, last: Instant }

struct UdpFwd { sock: UdpSocket, host_port: u16, guest_port: u16, peer: Option<SocketAddr> }

enum Event {
    Connected(u64, std::io::Result<TcpStream>),
    Dns { guest: SocketAddrV4, reply: Vec<u8> },
}

struct Stack {
    verbose: bool,
    iface: Interface,
    dev: VDev,
    sockets: SocketSet<'static>,
    guest_mac: Option<[u8; 6]>,
    guest_ip: Ipv4Addr,
    conns: HashMap<u64, TcpConn>,
    next_id: u64,
    next_port: u16,
    udp: Vec<UdpNat>,
    tcp_fwd: Vec<(TcpListener, u16)>,
    udp_fwd: Vec<UdpFwd>,
    ev_tx: Sender<Event>,
    ev_rx: Receiver<Event>,
    out: Arc<Mutex<VecDeque<Vec<u8>>>>,
    notify: Arc<Mutex<Option<Notify>>>,
    ip_id: u16,
    t0: Instant,
}

fn now_ms(t0: Instant) -> SInstant { SInstant::from_millis(t0.elapsed().as_millis() as i64) }

impl Stack {
    fn new(verbose: bool, out: Arc<Mutex<VecDeque<Vec<u8>>>>, notify: Arc<Mutex<Option<Notify>>>,
           tcp_fwd: Vec<(TcpListener, u16)>, udp_fwd: Vec<UdpFwd>) -> Self {
        let mut dev = VDev::default();
        let t0 = Instant::now();
        let mut cfg = Config::new(HardwareAddress::Ethernet(EthernetAddress(GATEWAY_MAC)));
        cfg.random_seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
        let mut iface = Interface::new(cfg, &mut dev, now_ms(t0));
        iface.update_ip_addrs(|a| { let _ = a.push(IpCidr::new(GATEWAY_IP.into(), 24)); });
        // "Any IP": accept TCP for every destination routed through ourselves.
        iface.routes_mut().add_default_ipv4_route(GATEWAY_IP).expect("route");
        iface.set_any_ip(true);
        let (ev_tx, ev_rx) = channel();
        Self {
            verbose, iface, dev, sockets: SocketSet::new(vec![]), guest_mac: None, guest_ip: GUEST_IP,
            conns: HashMap::new(), next_id: 1, next_port: 49152, udp: Vec::new(), tcp_fwd, udp_fwd,
            ev_tx, ev_rx, out, notify, ip_id: 1, t0,
        }
    }

    fn run(&mut self, from_guest: Receiver<Vec<u8>>) {
        let mut idle = 0u32;
        loop {
            // Sleep briefly when nothing happened recently; frames from the
            // guest wake us immediately.
            let wait = if idle > 2 { Duration::from_millis(2) } else { Duration::ZERO };
            let mut busy = false;
            match from_guest.recv_timeout(wait) {
                Ok(f) => { self.from_guest(f); busy = true; }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            while let Ok(f) = from_guest.try_recv() { self.from_guest(f); }
            busy |= self.poll_host();
            self.iface.poll(now_ms(self.t0), &mut self.dev, &mut self.sockets);
            busy |= self.pump_tcp();
            self.iface.poll(now_ms(self.t0), &mut self.dev, &mut self.sockets);
            busy |= self.flush();
            idle = if busy { 0 } else { idle.saturating_add(1) };
        }
    }

    fn log(&self, m: impl FnOnce() -> String) {
        if self.verbose { eprintln!("[NET] {}", m()); } else { log::debug!("{}", m()); }
    }

    fn flush(&mut self) -> bool {
        if self.dev.tx.is_empty() { return false; }
        {
            let mut q = self.out.lock().unwrap();
            for f in self.dev.tx.drain(..) {
                if q.len() >= MAX_GUEST_QUEUE { q.pop_front(); }
                q.push_back(f);
            }
        }
        if let Some(n) = self.notify.lock().unwrap().as_ref() { n(); }
        true
    }

    // ------------------------------------------------ guest -> network

    fn from_guest(&mut self, f: Vec<u8>) {
        if f.len() < 14 { return; }
        let ethertype = u16::from_be_bytes([f[12], f[13]]);
        let src_mac: [u8; 6] = f[6..12].try_into().unwrap();
        match ethertype {
            0x0806 => {
                // ARP: answer only for addresses other than the guest's own
                // (any-IP mode would otherwise claim the guest's address in
                // its gratuitous/probe ARPs).
                if f.len() < 42 { return; }
                let spa = Ipv4Addr::new(f[28], f[29], f[30], f[31]);
                let tpa = Ipv4Addr::new(f[38], f[39], f[40], f[41]);
                if tpa == spa || tpa == self.guest_ip || tpa.is_unspecified() { return; }
                if !spa.is_unspecified() { self.guest_mac = Some(src_mac); }
                self.dev.rx.push_back(f);
            }
            0x0800 => {
                if f.len() < 34 || f[14] >> 4 != 4 { return; }
                let ihl = ((f[14] & 0xF) as usize) * 4;
                let tot = u16::from_be_bytes([f[16], f[17]]) as usize;
                if ihl < 20 || 14 + tot > f.len() || tot < ihl { return; }
                // Fragments are not supported (the radio does not send any).
                if u16::from_be_bytes([f[20], f[21]]) & 0x3FFF != 0 { return; }
                let proto = f[23];
                let src = Ipv4Addr::new(f[26], f[27], f[28], f[29]);
                let dst = Ipv4Addr::new(f[30], f[31], f[32], f[33]);
                self.guest_mac = Some(src_mac);
                if !src.is_unspecified() && src != self.guest_ip && (u32::from(src) & 0xFFFF_FF00) == 0x0A00_0200 {
                    self.guest_ip = src;
                }
                let l4 = &f[14 + ihl..14 + tot];
                match proto {
                    17 => self.guest_udp(src, dst, l4),
                    6 => {
                        if l4.len() < 20 || !is_unicast(dst) { return; }
                        let sport = u16::from_be_bytes([l4[0], l4[1]]);
                        let dport = u16::from_be_bytes([l4[2], l4[3]]);
                        let flags = l4[13];
                        if flags & 0x12 == 0x02 { self.guest_syn(src, sport, dst, dport); }
                        self.dev.rx.push_back(f);
                    }
                    1 if dst == GATEWAY_IP => self.dev.rx.push_back(f), // ping the gateway
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn guest_syn(&mut self, src: Ipv4Addr, sport: u16, dst: Ipv4Addr, dport: u16) {
        let key = (src, sport, dst, dport);
        if self.conns.values().any(|c| c.key == Some(key)) { return; }
        let mut s = tcp::Socket::new(tcp::SocketBuffer::new(vec![0; TCP_BUF]), tcp::SocketBuffer::new(vec![0; TCP_BUF]));
        s.set_nagle_enabled(false);
        s.set_timeout(Some(smoltcp::time::Duration::from_secs(120)));
        if s.listen(IpListenEndpoint { addr: Some(dst.into()), port: dport }).is_err() { return; }
        let handle = self.sockets.add(s);
        let id = self.next_id; self.next_id += 1;
        let target = SocketAddr::new(host_ip(dst).into(), dport);
        let desc = format!("tcp {}:{} -> {}", src, sport, target);
        self.log(|| format!("{} (connecting)", desc));
        let tx = self.ev_tx.clone();
        std::thread::spawn(move || {
            let r = TcpStream::connect_timeout(&target, Duration::from_secs(15));
            let _ = tx.send(Event::Connected(id, r));
        });
        self.conns.insert(id, TcpConn {
            handle, key: Some(key), host: None, connecting: true, to_host: Vec::new(),
            host_eof: false, host_wr_shut: false, born: Instant::now(), desc,
        });
    }

    fn guest_udp(&mut self, src: Ipv4Addr, dst: Ipv4Addr, u: &[u8]) {
        if u.len() < 8 { return; }
        let sport = u16::from_be_bytes([u[0], u[1]]);
        let dport = u16::from_be_bytes([u[2], u[3]]);
        let ulen = (u16::from_be_bytes([u[4], u[5]]) as usize).clamp(8, u.len());
        let payload = &u[8..ulen];
        if dport == 67 { self.dhcp(payload); return; }
        if !is_unicast(dst) { return; }
        if dst == GATEWAY_IP {
            if dport == 53 { self.dns(SocketAddrV4::new(src, sport), payload); return; }
            // Reply to a forwarded UDP port.
            if let Some(fw) = self.udp_fwd.iter().find(|f| f.host_port == dport && f.guest_port == sport) {
                if let Some(p) = fw.peer { let _ = fw.sock.send_to(payload, p); }
                return;
            }
        }
        let dst_sa = SocketAddrV4::new(dst, dport);
        let now = Instant::now();
        let idx = match self.udp.iter().position(|n| n.guest_port == sport && n.dst == dst_sa) {
            Some(i) => i,
            None => {
                let Ok(sock) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) else { return };
                let _ = sock.set_nonblocking(true);
                self.log(|| format!("udp {}:{} -> {}", src, sport, dst_sa));
                self.udp.push(UdpNat { sock, guest_port: sport, dst: dst_sa, last: now });
                self.udp.len() - 1
            }
        };
        let n = &mut self.udp[idx];
        n.last = now;
        let _ = n.sock.send_to(payload, SocketAddrV4::new(host_ip(dst), dport));
    }

    // ------------------------------------------------ network -> guest

    fn poll_host(&mut self) -> bool {
        let mut busy = false;
        let mut buf = vec![0u8; 65536];
        // Inbound TCP forwards.
        let mut accepted = Vec::new();
        for (l, gport) in &self.tcp_fwd {
            while let Ok((s, peer)) = l.accept() { accepted.push((s, peer, *gport)); }
        }
        for (s, peer, gport) in accepted {
            busy = true;
            let _ = s.set_nonblocking(true);
            let _ = s.set_nodelay(true);
            let mut sock = tcp::Socket::new(tcp::SocketBuffer::new(vec![0; TCP_BUF]), tcp::SocketBuffer::new(vec![0; TCP_BUF]));
            sock.set_nagle_enabled(false);
            sock.set_timeout(Some(smoltcp::time::Duration::from_secs(120)));
            let lport = self.alloc_port();
            let remote = IpEndpoint::new(self.guest_ip.into(), gport);
            if sock.connect(self.iface.context(), remote, (smoltcp::wire::IpAddress::from(GATEWAY_IP), lport)).is_err() { continue; }
            let handle = self.sockets.add(sock);
            let id = self.next_id; self.next_id += 1;
            let desc = format!("fwd tcp {} -> {}:{}", peer, self.guest_ip, gport);
            self.log(|| desc.clone());
            self.conns.insert(id, TcpConn {
                handle, key: None, host: Some(s), connecting: false, to_host: Vec::new(),
                host_eof: false, host_wr_shut: false, born: Instant::now(), desc,
            });
        }
        // Inbound UDP forwards.
        let mut pkts = Vec::new();
        for f in &mut self.udp_fwd {
            while let Ok((n, peer)) = f.sock.recv_from(&mut buf) {
                f.peer = Some(peer);
                pkts.push((SocketAddrV4::new(GATEWAY_IP, f.host_port), f.guest_port, buf[..n].to_vec()));
            }
        }
        // Outbound UDP replies.
        let now = Instant::now();
        for n in &mut self.udp {
            while let Ok((len, from)) = n.sock.recv_from(&mut buf) {
                n.last = now;
                // Present the reply as coming from the address the guest used.
                let from = match from { SocketAddr::V4(a) if a.ip() != &Ipv4Addr::LOCALHOST => a, _ => n.dst };
                pkts.push((from, n.guest_port, buf[..len].to_vec()));
            }
        }
        self.udp.retain(|n| now.duration_since(n.last) < UDP_IDLE);
        for (from, gport, data) in pkts {
            busy = true;
            let to = SocketAddrV4::new(self.guest_ip, gport);
            self.send_udp(from, to, &data);
        }
        // Resolver / connect results.
        while let Ok(ev) = self.ev_rx.try_recv() {
            busy = true;
            match ev {
                Event::Dns { guest, reply } => self.send_udp(SocketAddrV4::new(GATEWAY_IP, 53), guest, &reply),
                Event::Connected(id, r) => {
                    let Some(c) = self.conns.get_mut(&id) else { continue };
                    c.connecting = false;
                    match r {
                        Ok(s) => {
                            let _ = s.set_nonblocking(true);
                            let _ = s.set_nodelay(true);
                            c.host = Some(s);
                        }
                        Err(e) => {
                            if self.verbose { eprintln!("[NET] {}: {}", c.desc, e); }
                            self.sockets.get_mut::<tcp::Socket>(c.handle).abort();
                        }
                    }
                }
            }
        }
        busy
    }

    fn alloc_port(&mut self) -> u16 {
        self.next_port = if self.next_port >= 65000 { 49152 } else { self.next_port + 1 };
        self.next_port
    }

    /// Move data between smoltcp sockets and host sockets; drop finished pairs.
    fn pump_tcp(&mut self) -> bool {
        let mut busy = false;
        let mut buf = vec![0u8; TCP_BUF];
        let mut dead = Vec::new();
        for (id, c) in self.conns.iter_mut() {
            let s = self.sockets.get_mut::<tcp::Socket>(c.handle);
            if let Some(h) = c.host.as_mut() {
                // guest -> host
                loop {
                    if c.to_host.is_empty() && s.can_recv() {
                        if let Ok(n) = s.recv_slice(&mut buf) { c.to_host.extend_from_slice(&buf[..n]); }
                    }
                    if c.to_host.is_empty() { break; }
                    match h.write(&c.to_host) {
                        Ok(0) => break,
                        Ok(n) => { c.to_host.drain(..n); busy = true; }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                        Err(_) => { s.abort(); break; }
                    }
                }
                if !s.may_recv() && c.to_host.is_empty() && !c.host_wr_shut
                    && !matches!(s.state(), tcp::State::Listen | tcp::State::SynReceived | tcp::State::SynSent) {
                    let _ = h.shutdown(Shutdown::Write);
                    c.host_wr_shut = true;
                }
                // host -> guest
                while !c.host_eof && s.may_send() {
                    let room = s.send_capacity() - s.send_queue();
                    if room == 0 { break; }
                    match h.read(&mut buf[..room]) {
                        Ok(0) => { c.host_eof = true; s.close(); busy = true; }
                        Ok(n) => { let _ = s.send_slice(&buf[..n]); busy = true; }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                        Err(_) => { c.host_eof = true; s.abort(); }
                    }
                }
            }
            let st = s.state();
            let stale = st == tcp::State::Listen && !c.connecting && c.born.elapsed() > Duration::from_secs(30);
            if matches!(st, tcp::State::Closed | tcp::State::TimeWait) || stale
                || (c.host_eof && c.host_wr_shut && st == tcp::State::Closed) {
                dead.push(*id);
            }
        }
        for id in dead {
            if let Some(c) = self.conns.remove(&id) {
                if !c.connecting {
                    if self.verbose { eprintln!("[NET] {} closed", c.desc); }
                    self.sockets.remove(c.handle);
                } else {
                    // Keep the socket until the connect attempt reports back.
                    self.conns.insert(id, c);
                }
            }
        }
        busy
    }

    // ------------------------------------------------ frame builders

    fn send_udp(&mut self, src: SocketAddrV4, dst: SocketAddrV4, payload: &[u8]) {
        let dst_mac = if dst.ip().is_broadcast() { [0xFF; 6] } else { self.guest_mac.unwrap_or([0xFF; 6]) };
        let ulen = 8 + payload.len();
        let mut f = Vec::with_capacity(14 + 20 + ulen);
        f.extend_from_slice(&dst_mac);
        f.extend_from_slice(&GATEWAY_MAC);
        f.extend_from_slice(&[0x08, 0x00]);
        let id = self.ip_id; self.ip_id = self.ip_id.wrapping_add(1);
        let mut ip = [0u8; 20];
        ip[0] = 0x45;
        ip[2..4].copy_from_slice(&((20 + ulen) as u16).to_be_bytes());
        ip[4..6].copy_from_slice(&id.to_be_bytes());
        ip[8] = 64;
        ip[9] = 17;
        ip[12..16].copy_from_slice(&src.ip().octets());
        ip[16..20].copy_from_slice(&dst.ip().octets());
        let c = checksum(&[&ip]);
        ip[10..12].copy_from_slice(&c.to_be_bytes());
        f.extend_from_slice(&ip);
        let mut u = Vec::with_capacity(ulen);
        u.extend_from_slice(&src.port().to_be_bytes());
        u.extend_from_slice(&dst.port().to_be_bytes());
        u.extend_from_slice(&(ulen as u16).to_be_bytes());
        u.extend_from_slice(&[0, 0]);
        u.extend_from_slice(payload);
        let mut pseudo = [0u8; 12];
        pseudo[0..4].copy_from_slice(&src.ip().octets());
        pseudo[4..8].copy_from_slice(&dst.ip().octets());
        pseudo[9] = 17;
        pseudo[10..12].copy_from_slice(&(ulen as u16).to_be_bytes());
        let mut c = checksum(&[&pseudo, &u]);
        if c == 0 { c = 0xFFFF; }
        u[6..8].copy_from_slice(&c.to_be_bytes());
        f.extend_from_slice(&u);
        self.dev.tx.push(f);
    }

    // ------------------------------------------------ DHCP server

    fn dhcp(&mut self, p: &[u8]) {
        if p.len() < 240 || p[0] != 1 || p[236..240] != [99, 130, 83, 99] { return; }
        let mut kind = 0u8;
        let mut i = 240;
        while i < p.len() {
            let code = p[i];
            if code == 255 { break; }
            if code == 0 { i += 1; continue; }
            if i + 1 >= p.len() { break; }
            let len = p[i + 1] as usize;
            if code == 53 && len >= 1 && i + 2 < p.len() { kind = p[i + 2]; }
            i += 2 + len;
        }
        let reply = match kind { 1 => 2, 3 => 5, _ => return }; // DISCOVER->OFFER, REQUEST->ACK
        let mut r = vec![0u8; 240];
        r[0] = 2; r[1] = 1; r[2] = 6;
        r[4..8].copy_from_slice(&p[4..8]);       // xid
        r[10..12].copy_from_slice(&p[10..12]);   // flags
        r[16..20].copy_from_slice(&self.guest_ip.octets()); // yiaddr
        r[20..24].copy_from_slice(&GATEWAY_IP.octets());    // siaddr
        r[28..44].copy_from_slice(&p[28..44]);   // chaddr
        r[236..240].copy_from_slice(&[99, 130, 83, 99]);
        let gw = GATEWAY_IP.octets();
        r.extend_from_slice(&[53, 1, reply]);
        r.extend_from_slice(&[54, 4]); r.extend_from_slice(&gw);
        r.extend_from_slice(&[51, 4]); r.extend_from_slice(&86400u32.to_be_bytes());
        r.extend_from_slice(&[58, 4]); r.extend_from_slice(&43200u32.to_be_bytes());
        r.extend_from_slice(&[59, 4]); r.extend_from_slice(&75600u32.to_be_bytes());
        r.extend_from_slice(&[1, 4]); r.extend_from_slice(&NETMASK.octets());
        r.extend_from_slice(&[3, 4]); r.extend_from_slice(&gw);
        r.extend_from_slice(&[6, 4]); r.extend_from_slice(&gw);
        r.extend_from_slice(&[28, 4, 10, 0, 2, 255]);
        r.push(255);
        if r.len() < 300 { r.resize(300, 0); }
        self.guest_mac = Some(p[28..34].try_into().unwrap());
        let ip = self.guest_ip;
        self.log(|| format!("dhcp {} -> {}", if reply == 2 { "offer" } else { "ack" }, ip));
        self.send_udp(SocketAddrV4::new(GATEWAY_IP, 67), SocketAddrV4::new(Ipv4Addr::BROADCAST, 68), &r);
    }

    // ------------------------------------------------ DNS proxy

    fn dns(&mut self, guest: SocketAddrV4, q: &[u8]) {
        let Some((name, qtype, qend)) = parse_dns_question(q) else { return };
        let query = q[..qend].to_vec();
        let tx = self.ev_tx.clone();
        let verbose = self.verbose;
        std::thread::spawn(move || {
            let ips: Option<Vec<Ipv4Addr>> = if qtype == 1 || qtype == 28 || qtype == 255 {
                (name.as_str(), 0).to_socket_addrs().ok().map(|it| {
                    let mut v: Vec<Ipv4Addr> = it.filter_map(|a| match a { SocketAddr::V4(a) => Some(*a.ip()), _ => None }).collect();
                    v.dedup();
                    v
                })
            } else { Some(Vec::new()) };
            if verbose { eprintln!("[NET] dns {} type {} -> {:?}", name, qtype, ips); }
            let reply = dns_reply(&query, qtype, ips.as_deref());
            let _ = tx.send(Event::Dns { guest, reply });
        });
    }
}

/// Destination as seen from the host: the gateway address means "this host".
fn host_ip(dst: Ipv4Addr) -> Ipv4Addr { if dst == GATEWAY_IP { Ipv4Addr::LOCALHOST } else { dst } }

fn is_unicast(a: Ipv4Addr) -> bool {
    !(a.is_broadcast() || a.is_multicast() || a.is_unspecified() || a.octets()[3] == 255 && (u32::from(a) & 0xFFFF_FF00) == 0x0A00_0200)
}

fn checksum(parts: &[&[u8]]) -> u16 {
    let mut sum = 0u32;
    for p in parts {
        let mut it = p.chunks(2);
        for c in &mut it { sum += u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)]) as u32; }
    }
    while sum >> 16 != 0 { sum = (sum & 0xFFFF) + (sum >> 16); }
    !(sum as u16)
}

/// (name, qtype, end offset of the question section).
fn parse_dns_question(q: &[u8]) -> Option<(String, u16, usize)> {
    if q.len() < 12 || q[2] & 0x80 != 0 || u16::from_be_bytes([q[4], q[5]]) != 1 { return None; }
    let mut i = 12;
    let mut labels = Vec::new();
    loop {
        let l = *q.get(i)? as usize;
        i += 1;
        if l == 0 { break; }
        if l & 0xC0 != 0 { return None; }
        labels.push(String::from_utf8_lossy(q.get(i..i + l)?).into_owned());
        i += l;
    }
    let qtype = u16::from_be_bytes([*q.get(i)?, *q.get(i + 1)?]);
    Some((labels.join("."), qtype, i + 4))
}

/// Build a response to `query` (header + question). `ips` None = NXDOMAIN.
fn dns_reply(query: &[u8], qtype: u16, ips: Option<&[Ipv4Addr]>) -> Vec<u8> {
    let mut r = query.to_vec();
    let rd = query[2] & 0x01;
    r[2] = 0x80 | rd; // QR, opcode 0, RD copied
    let answers: Vec<Ipv4Addr> = match ips { Some(v) if qtype == 1 || qtype == 255 => v.to_vec(), _ => Vec::new() };
    let rcode = match ips { None => 3, Some(v) if v.is_empty() && qtype == 1 => 3, _ => 0 };
    r[3] = 0x80 | rcode; // RA
    r[6..8].copy_from_slice(&(answers.len() as u16).to_be_bytes());
    r[8..12].copy_from_slice(&[0, 0, 0, 0]);
    for ip in answers {
        r.extend_from_slice(&[0xC0, 0x0C, 0, 1, 0, 1]);
        r.extend_from_slice(&60u32.to_be_bytes());
        r.extend_from_slice(&[0, 4]);
        r.extend_from_slice(&ip.octets());
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_forwards() {
        let f: PortForward = "8080:80".parse().unwrap();
        assert_eq!((f.proto, f.host.to_string().as_str(), f.guest_port), (Proto::Tcp, "127.0.0.1:8080", 80));
        let f: PortForward = "udp:0.0.0.0:5353:53".parse().unwrap();
        assert_eq!((f.proto, f.host.to_string().as_str(), f.guest_port), (Proto::Udp, "0.0.0.0:5353", 53));
        let f: PortForward = "tcp::2323-:23".parse().unwrap();
        assert_eq!((f.host.port(), f.guest_port), (2323, 23));
        let f: PortForward = "tcp:0.0.0.0:8080-10.0.2.15:80".parse().unwrap();
        assert_eq!((f.host.to_string().as_str(), f.guest_port), ("0.0.0.0:8080", 80));
        assert!("abc".parse::<PortForward>().is_err());
    }

    #[test]
    fn dns_roundtrip() {
        // id 0x1234, RD, 1 question: a.b IN A
        let q = [0x12, 0x34, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 1, b'a', 1, b'b', 0, 0, 1, 0, 1];
        let (name, t, end) = parse_dns_question(&q).unwrap();
        assert_eq!((name.as_str(), t, end), ("a.b", 1, q.len()));
        let r = dns_reply(&q[..end], 1, Some(&[Ipv4Addr::new(1, 2, 3, 4)]));
        assert_eq!(&r[0..2], &[0x12, 0x34]);
        assert_eq!(u16::from_be_bytes([r[6], r[7]]), 1);
        assert_eq!(&r[r.len() - 4..], &[1, 2, 3, 4]);
    }

    /// A guest made of a second smoltcp stack: outbound TCP to the host via
    /// the gateway address, and an inbound forwarded port.
    #[test]
    fn tcp_nat_and_forward() {
        use smoltcp::wire::IpAddress;
        let echo = TcpListener::bind("127.0.0.1:0").unwrap();
        let echo_port = echo.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = echo.accept().unwrap();
            let mut b = [0u8; 5];
            s.read_exact(&mut b).unwrap();
            s.write_all(&b).unwrap();
        });
        let fwd_port = { let l = TcpListener::bind("127.0.0.1:0").unwrap(); l.local_addr().unwrap().port() };
        let nb = NetBridge::start(NetConfig { forwards: vec![format!("tcp:{}:80", fwd_port).parse().unwrap()], verbose: true }).unwrap();

        let mut dev = VDev::default();
        let t0 = Instant::now();
        let mut iface = Interface::new(Config::new(HardwareAddress::Ethernet(EthernetAddress([0, 0x22, 0x61, 1, 2, 3]))), &mut dev, now_ms(t0));
        iface.update_ip_addrs(|a| { let _ = a.push(IpCidr::new(GUEST_IP.into(), 24)); });
        iface.routes_mut().add_default_ipv4_route(GATEWAY_IP).unwrap();
        let mut set = SocketSet::new(vec![]);
        let mk = || tcp::Socket::new(tcp::SocketBuffer::new(vec![0; 4096]), tcp::SocketBuffer::new(vec![0; 4096]));
        let mut c = mk();
        c.connect(iface.context(), (IpAddress::from(GATEWAY_IP), echo_port), 40000).unwrap();
        let ch = set.add(c);
        let mut l = mk();
        l.listen(80).unwrap();
        let lh = set.add(l);

        let client = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            let mut s = TcpStream::connect(("127.0.0.1", fwd_port)).unwrap();
            s.write_all(b"ping").unwrap();
            let mut b = [0u8; 4];
            s.read_exact(&mut b).unwrap();
            b
        });
        let (mut sent, mut got, mut fwd_done) = (false, Vec::new(), false);
        while t0.elapsed() < Duration::from_secs(5) && !(got.len() == 5 && fwd_done) {
            while let Some(f) = nb.recv() { dev.rx.push_back(f); }
            iface.poll(now_ms(t0), &mut dev, &mut set);
            let s = set.get_mut::<tcp::Socket>(ch);
            if s.may_send() && !sent { s.send_slice(b"hello").unwrap(); sent = true; }
            if s.can_recv() { let mut b = [0u8; 16]; let n = s.recv_slice(&mut b).unwrap(); got.extend_from_slice(&b[..n]); }
            let s = set.get_mut::<tcp::Socket>(lh);
            if s.can_recv() && s.recv_queue() >= 4 { let mut b = [0u8; 4]; s.recv_slice(&mut b).unwrap(); assert_eq!(&b, b"ping"); s.send_slice(b"pong").unwrap(); fwd_done = true; }
            iface.poll(now_ms(t0), &mut dev, &mut set);
            for f in dev.tx.drain(..) { nb.send(f); }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(got, b"hello");
        assert!(fwd_done);
        for _ in 0..200 {
            while let Some(f) = nb.recv() { dev.rx.push_back(f); }
            iface.poll(now_ms(t0), &mut dev, &mut set);
            for f in dev.tx.drain(..) { nb.send(f); }
            if client.is_finished() { break; }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(&client.join().unwrap(), b"pong");
    }

    /// DHCP DISCOVER -> OFFER through the public API.
    #[test]
    fn dhcp_offer() {
        let nb = NetBridge::start(NetConfig::default()).unwrap();
        let mut d = vec![0u8; 300];
        d[0] = 1; d[1] = 1; d[2] = 6; d[4..8].copy_from_slice(&[1, 2, 3, 4]);
        d[28..34].copy_from_slice(&[0, 0x22, 0x61, 1, 2, 3]);
        d[236..240].copy_from_slice(&[99, 130, 83, 99]);
        d[240..244].copy_from_slice(&[53, 1, 1, 255]);
        let mut f = vec![0xFF; 6];
        f.extend_from_slice(&[0, 0x22, 0x61, 1, 2, 3, 8, 0]);
        let ulen = 8 + d.len();
        let mut ip = vec![0x45, 0, 0, 0, 0, 0, 0, 0, 64, 17, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255];
        ip[2..4].copy_from_slice(&((20 + ulen) as u16).to_be_bytes());
        f.extend_from_slice(&ip);
        f.extend_from_slice(&[0, 68, 0, 67]);
        f.extend_from_slice(&(ulen as u16).to_be_bytes());
        f.extend_from_slice(&[0, 0]);
        f.extend_from_slice(&d);
        nb.send(f);
        let t = Instant::now();
        let r = loop {
            if let Some(r) = nb.recv() { break r; }
            assert!(t.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(&r[30..34], &[255, 255, 255, 255]);
        assert_eq!(&r[42 + 16..42 + 20], &GUEST_IP.octets());
        assert_eq!(&r[42 + 240..42 + 243], &[53, 1, 2]);
    }
}
