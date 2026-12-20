//! Targeted local variant of the Yeelight WiFi Light Inter-Operation
//! Specification. Discovery is pinned to one private address. A firmware
//! requiring multicast cannot be controlled by this adapter.
use super::{Error, Light, Result, Value, json};
use serde::Deserialize;
use std::{
    net::{Ipv4Addr, SocketAddrV4},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpStream, UdpSocket},
    time::timeout,
};

const MISMATCH: Error = Error::NotSent("Yeelight peer identity or capabilities not verified");
const FAILED: Error = Error::Unavailable("Yeelight LAN peer");
const INVALID: Error = Error::Protocol("Yeelight LAN response");
const MAX: usize = 4096;
const WAIT: Duration = Duration::from_secs(3);
const SEARCH: &[u8] = b"M-SEARCH * HTTP/1.1\r\nMAN: \"ssdp:discover\"\r\nST: wifi_bulb\r\n\r\n";
#[derive(Clone, Copy)]
pub(super) struct Ports {
    pub(super) udp: u16,
    pub(super) tcp: u16,
}
impl Ports {
    pub(super) const STANDARD: Self = Self {
        udp: 1982,
        tcp: 55443,
    };
}
struct Capabilities {
    power: bool,
    brightness: bool,
    temperature: bool,
}
fn identify(lamp: &Light, port: u16, packet: &[u8]) -> Result<Capabilities> {
    let mut lines = std::str::from_utf8(packet)
        .map_err(|_| MISMATCH)?
        .split("\r\n");
    if lines.next() != Some("HTTP/1.1 200 OK") {
        return Err(MISMATCH);
    }
    let (mut model, mut id, mut location, mut support) = (None, None, None, None);
    for line in lines.filter(|s| !s.is_empty()) {
        if line.contains(['\r', '\n', '\0']) {
            return Err(MISMATCH);
        }
        let (name, value) = line.split_once(':').ok_or(MISMATCH)?;
        if name.trim() != name {
            return Err(MISMATCH);
        }
        let slot = match name.to_ascii_lowercase().as_str() {
            "model" => &mut model,
            "id" => &mut id,
            "location" => &mut location,
            "support" => &mut support,
            _ => continue,
        };
        if slot.replace(value.trim()).is_some() {
            return Err(MISMATCH);
        }
    }
    let expected = format!("yeelight://{}:{port}", lamp.host);
    let capabilities = support.ok_or(MISMATCH)?;
    let allows = |cmd: &str| {
        capabilities
            .split_ascii_whitespace()
            .any(|word| word == cmd)
    };
    if location != Some(expected.as_str())
        || model != Some(lamp.model.as_str())
        || !id.is_some_and(|s| s.eq_ignore_ascii_case(&lamp.id))
        || !allows("get_prop")
    {
        return Err(MISMATCH);
    }
    Ok(Capabilities {
        power: allows("set_power"),
        brightness: allows("set_bright"),
        temperature: allows("set_ct_abx"),
    })
}

async fn discover(lamp: &Light, ports: Ports) -> Result<Capabilities> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .await
        .map_err(|_| FAILED)?;
    socket.set_broadcast(false).map_err(|_| FAILED)?;
    let peer = SocketAddrV4::new(lamp.host, ports.udp);
    if socket.send_to(SEARCH, peer).await.map_err(|_| FAILED)? != SEARCH.len() {
        return Err(FAILED);
    }
    let mut data = [0u8; MAX + 1];
    let (n, from) = socket.recv_from(&mut data).await.map_err(|_| FAILED)?;
    if n > MAX || from.ip() != lamp.host {
        return Err(MISMATCH);
    }
    identify(lamp, ports.tcp, &data[..n])
}

#[derive(Deserialize)]
struct Message {
    id: Option<u32>,
    method: Option<String>,
    result: Option<Vec<String>>,
    error: Option<Value>,
}
type Socket = BufReader<TcpStream>;
async fn rpc(socket: &mut Socket, id: u32, setting: Option<bool>) -> Result<Vec<String>> {
    let command = match setting {
        None => json!({"id":id,"method":"get_prop","params":["power","id","model"]}),
        Some(on) => {
            json!({"id":id,"method":"set_power","params":[if on{"on"}else{"off"},"sudden",30]})
        }
    };
    exchange(socket, id, command).await
}
async fn exchange(socket: &mut Socket, id: u32, command: Value) -> Result<Vec<String>> {
    let mut bytes = serde_json::to_vec(&command).map_err(|_| INVALID)?;
    bytes.extend_from_slice(b"\r\n");
    socket
        .get_mut()
        .write_all(&bytes)
        .await
        .map_err(|_| FAILED)?;
    for _ in 0..8 {
        let mut line = Vec::new();
        let n = (&mut *socket)
            .take((MAX + 1) as u64)
            .read_until(b'\n', &mut line)
            .await
            .map_err(|_| FAILED)?;
        if n > MAX || !line.ends_with(b"\r\n") {
            return Err(INVALID);
        }
        let response: Message = serde_json::from_slice(&line).map_err(|_| INVALID)?;
        if response.method.as_deref() == Some("props")
            && response.id.is_none()
            && response.result.is_none()
            && response.error.is_none()
        {
            continue;
        }
        if response.id != Some(id) || response.method.is_some() || response.error.is_some() {
            return Err(INVALID);
        }
        return response.result.ok_or(INVALID);
    }
    Err(INVALID)
}

async fn power(socket: &mut Socket, lamp: &Light, id: u32) -> Result<bool> {
    let values = rpc(socket, id, None).await?;
    let [value, peer, model] = values.as_slice() else {
        return Err(INVALID);
    };
    // The protocol specifies an empty string for unsupported get_prop fields.
    // When the TCP peer also provides identity, it must match discovery.
    if (!peer.is_empty() && !peer.eq_ignore_ascii_case(&lamp.id))
        || (!model.is_empty() && model != &lamp.model)
    {
        return Err(MISMATCH);
    }
    match value.as_str() {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(INVALID),
    }
}

async fn inspect(lamp: &Light, ports: Ports) -> Result<(Socket, bool, Capabilities)> {
    timeout(WAIT, async {
        let supported = discover(lamp, ports).await?;
        let mut socket = BufReader::new(
            TcpStream::connect((lamp.host, ports.tcp))
                .await
                .map_err(|_| FAILED)?,
        );
        let before = power(&mut socket, lamp, 1).await?;
        Ok((socket, before, supported))
    })
    .await
    .map_err(|_| Error::Timeout("Yeelight peer check"))?
}

fn measured(s: &str, min: u32, max: u32) -> Result<Option<u32>> {
    if s.is_empty() {
        return Ok(None);
    }
    s.parse::<u32>()
        .ok()
        .filter(|x| (min..=max).contains(x))
        .map(Some)
        .ok_or(INVALID)
}

/// Read-only metadata inspection. A firmware claiming a setter does not extend the grant.
pub(super) async fn details(lamp: &Light, ports: Ports) -> Result<Value> {
    let (mut socket, before, cap) = inspect(lamp, ports).await?;
    let cmd = json!({"id":2,"method":"get_prop","params":["bright","ct","power","id","model"]});
    let readings = timeout(WAIT, exchange(&mut socket, 2, cmd))
        .await
        .map_err(|_| FAILED)??;
    let [bright, ct, current, id, model] = readings.as_slice() else {
        return Err(INVALID);
    };
    if (!id.is_empty() && !id.eq_ignore_ascii_case(&lamp.id))
        || (!model.is_empty() && model != &lamp.model)
    {
        return Err(MISMATCH);
    }
    let on = match current.as_str() {
        "on" => true,
        "off" => false,
        _ => return Err(INVALID),
    };
    let brightness = measured(bright, 1, 100)?;
    let kelvin = measured(ct, 1000, 15000)?;
    Ok(
        json!({"name":lamp.name,"model":lamp.model,"power":on,"brightnessPercent":brightness,
        "colorTemperatureK":kelvin,"stateChangedDuringRead":before!=on,
        "advertised":{"power":cap.power,"brightness":cap.brightness,"colorTemperature":cap.temperature},
        "authorized":{"power":lamp.control&&cap.power,"brightness":false,"colorTemperature":false},
        "transport":"yeelight_lan","readOnly":true,"execute":false,"sent":false,"localOnly":true,
        "complete":true,"optionalFieldsAvailable":brightness.is_some()&&kelvin.is_some()}),
    )
}

pub(super) async fn run(
    lamp: &Light,
    desired: Option<bool>,
    execute: bool,
    ports: Ports,
    still_allowed: impl FnOnce() -> bool,
) -> Result<Value> {
    if execute && (!lamp.control || desired.is_none()) {
        return Err(MISMATCH);
    }
    let (mut socket, before, support) = inspect(lamp, ports).await?;
    let permitted = support.power && lamp.control;
    let mut report = json!({"name":lamp.name,"model":lamp.model,"localOnly":true,"transport":"yeelight_lan",
        "power":before,"writable":permitted,"execute":execute,"complete":true,"status":"read","sent":false});
    let Some(target) = desired else {
        return Ok(report);
    };
    report["target"] = json!(target);
    if !permitted {
        report["complete"] = json!(false);
        report["status"] = json!("denied");
        return Ok(report);
    }
    if !execute {
        report["status"] = json!("preview");
        return Ok(report);
    }
    if target == before {
        report["status"] = json!("unchanged");
        return Ok(report);
    }
    if !still_allowed() {
        return Err(Error::NotSent("LAN grant changed"));
    }
    report["before"] = json!(before);
    report.as_object_mut().unwrap().shift_remove("power");
    // After this point failure is ambiguous. No second write is allowed.
    report["sent"] = Value::Null;
    let ack = matches!(timeout(WAIT,rpc(&mut socket,2,Some(target))).await,Ok(Ok(v)) if v==["ok"]);
    if ack {
        report["sent"] = json!(true)
    }
    let actual = if ack {
        timeout(WAIT, power(&mut socket, lamp, 3))
            .await
            .ok()
            .and_then(Result::ok)
    } else {
        drop(socket);
        inspect(lamp, ports).await.ok().map(|(_, power, _)| power)
    };
    let status = match (ack, actual) {
        (true, Some(value)) if value == target => "verified",
        (true, Some(_)) => "mismatch",
        _ => "uncertain",
    };
    report["complete"] = json!(status == "verified");
    report["status"] = json!(status);
    report["power"] = json!(actual);
    if actual.is_some() {
        report["readbackTransport"] = json!("yeelight_lan")
    }
    Ok(report)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_redirects_ambiguous_headers_and_incorrect_identity() {
        let l = Light {
            name: "test".into(),
            host: Ipv4Addr::LOCALHOST,
            id: "0x000000000012abcd".into(),
            model: "mono".into(),
            control: true,
        };
        let packet = "HTTP/1.1 200 OK\r\nLOCATION: yeelight://127.0.0.1:55443\r\nid: 0x000000000012abcd\r\nmodel: mono\r\nsupport: get_prop set_power\r\n";
        assert!(identify(&l, 55443, packet.as_bytes()).unwrap().power);
        for bad in [
            packet.replace("abcd", "abce"),
            packet.replace("mono", "color"),
            packet.replace("127.0.0.1", "127.0.0.2"),
            packet.replace("55443", "1234"),
            packet.replace("get_prop", "unused"),
            format!("{packet}ID: 0x000000000012abcd\r\n"),
        ] {
            assert!(identify(&l, 55443, bad.as_bytes()).is_err())
        }
        assert!(
            !identify(&l, 55443, packet.replace("set_power", "other").as_bytes())
                .unwrap()
                .power
        );
    }
}
