//! TS5003-10 port selection, status decoding and read-only diagnostics.
use serialport::{SerialPort, SerialPortType};
use std::time::{Duration, Instant};

#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Status {
    pub temperature: i8,
    pub volts: f32,
    pub amps: f32,
    pub state: u8,
    pub fault: u8,
}

const REQUESTS: [[u8; 5]; 2] = [[0x3e, 0x9a, 1, 0, 0xd9], [0x3e, 0x9a, 2, 0, 0xda]];

impl Status {
    pub fn faults(&self) -> String {
        let flags = [
            "欠压",
            "过压",
            "驱动过温",
            "电机过温",
            "过流",
            "短路",
            "堵转",
            "通信超时",
        ];
        flags
            .iter()
            .enumerate()
            .filter(|(i, _)| self.fault & (1 << i) != 0)
            .map(|(_, s)| *s)
            .collect::<Vec<_>>()
            .join("、")
    }
}

const SAMPLE: &str = include_str!("../../import/rs485-sample.txt");
fn sample(i: usize) -> Result<Vec<u8>, String> {
    SAMPLE
        .lines()
        .filter_map(|s| s.split_once("RX="))
        .nth(i)
        .ok_or("样本缺少应答")?
        .1
        .split_whitespace()
        .map(|s| u8::from_str_radix(s, 16).map_err(|e| e.to_string()))
        .collect()
}

pub fn replay() -> Result<[Status; 2], String> {
    Ok([
        decode(&REQUESTS[0], &sample(0)?)?,
        decode(&REQUESTS[1], &sample(1)?)?,
    ])
}

pub(super) fn sum(bytes: &[u8]) -> u8 {
    bytes.iter().copied().fold(0, u8::wrapping_add)
}
pub(super) fn decode(tx: &[u8; 5], bytes: &[u8]) -> Result<Status, String> {
    let b = bytes.strip_prefix(tx).unwrap_or(bytes);
    if b.len() != 13
        || b[..3] != tx[..3]
        || b[3] != 7
        || sum(&b[..4]) != b[4]
        || sum(&b[5..12]) != b[12]
    {
        return Err(format!("ID {} 回包异常，收到 {} 字节", tx[2], b.len()));
    }
    Ok(Status {
        temperature: b[5] as i8,
        volts: u16::from_le_bytes([b[6], b[7]]) as f32 / 100.,
        amps: u16::from_le_bytes([b[8], b[9]]) as f32 / 100.,
        state: b[10],
        fault: b[11],
    })
}

fn query(port: &mut dyn SerialPort, tx: &[u8; 5]) -> Result<Status, String> {
    if port.bytes_to_read().map_err(|e| e.to_string())? != 0 {
        return Err("检测到总线流量，已取消".into());
    }
    port.write_all(tx).map_err(|e| e.to_string())?;
    let mut buf = [0u8; 32];
    let mut n = 0;
    let start = Instant::now();
    while n < buf.len() && start.elapsed() < Duration::from_millis(140) {
        match port.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(len) => n += len,
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                if n >= 13 {
                    break;
                }
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    if n == 0 {
        return Err(format!("ID {} 应答超时", tx[2]));
    }
    decode(tx, &buf[..n])
}

pub(super) fn open() -> Result<Box<dyn SerialPort>, String> {
    let ports = serialport::available_ports().map_err(|e| e.to_string())?;
    let matched = ports.into_iter().any(|p| {
        p.port_name == "COM5"
            && matches!(p.port_type,SerialPortType::UsbPort(u) if (u.vid,u.pid)==(0x1a86,0x7523))
    });
    if !matched {
        return Err("COM5 未找到匹配的 CH340 转接板".into());
    }
    let mut port = serialport::new("COM5", 1_000_000)
        .dtr_on_open(false)
        .timeout(Duration::from_millis(20))
        .open()
        .map_err(|e| e.to_string())?;
    port.write_request_to_send(false)
        .map_err(|e| e.to_string())?;
    std::thread::sleep(Duration::from_millis(150));
    Ok(port)
}
pub fn snapshot() -> Result<[Status; 2], String> {
    let mut port = open()?;
    let first = query(&mut *port, &REQUESTS[0])?;
    if first.fault != 0 {
        return Err(format!(
            "ID 1 故障 0x{:02X} {}，停止查询。{:.2} V / {:.2} A / {} °C",
            first.fault,
            first.faults(),
            first.volts,
            first.amps,
            first.temperature
        ));
    }
    let second = query(&mut *port, &REQUESTS[1])?;
    Ok([first, second])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multiple_faults() {
        let mut s = replay().unwrap();
        s[0].fault = 0x82;
        assert_eq!(s[0].faults(), "过压、通信超时");
    }
    #[test]
    fn recorded_frames() {
        for (i, tx) in REQUESTS.iter().enumerate() {
            assert_eq!(sum(&tx[..4]), tx[4]);
            let b = sample(i).unwrap();
            let s = decode(tx, &b).unwrap();
            assert_eq!(
                s,
                Status {
                    temperature: 28 + i as i8,
                    volts: [23.94, 24.0][i],
                    amps: 0.,
                    state: 0,
                    fault: 0
                }
            );
            assert_eq!(decode(tx, &[tx.as_slice(), &b].concat()).unwrap(), s);
            assert!(decode(&REQUESTS[1 - i], &b).is_err());
            for j in 0..b.len() {
                assert!(decode(tx, &b[..j]).is_err());
                let mut bad = b.clone();
                bad[j] ^= 1;
                assert!(decode(tx, &bad).is_err());
            }
        }
    }
}
