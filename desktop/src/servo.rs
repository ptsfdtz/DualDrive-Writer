//! HLS3950M on the TTL side of the same adapter as the 1 Mbps TS drives.
//! Only change the PC's baud rate. Never touch the servo's EEPROM.
use serialport::SerialPort;
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub const ID: u8 = 3;
pub const BAUD: u32 = 115_200;
const TS_BAUD: u32 = 1_000_000;
type Result<T> = std::result::Result<T, String>;

// HLS §§4.6–4.7. The drive owns its electrical protections. These
// register values are read only for diagnostics.
pub const MA_PER_COUNT: f32 = 6.5;

#[derive(Clone, Copy, Debug, Default)]
pub struct Protection {
    pub unload: u8,
    pub current: u16,
    pub delay_ms: u16,
    pub goal_current: u16,
}

impl Protection {
    fn from_table(b: &[u8]) -> Self {
        Self {
            unload: b[19],
            current: word(b, 28),
            delay_ms: u16::from(b[38]) * 10,
            goal_current: word(b, 44),
        }
    }
}

/// Each pair is (acceleration, speed) in HLS registers 41 and 46.
/// Fast follows machine.toml, and slower profiles respect lower custom values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
#[repr(u8)]
pub enum PenProfile {
    #[default]
    Fast = 0,
    Standard = 1,
    Gentle = 2,
}

impl PenProfile {
    pub(crate) fn from_byte(value: u8) -> Self {
        match value {
            0 => Self::Fast,
            1 => Self::Standard,
            _ => Self::Gentle,
        }
    }

    pub fn apply(self, mut cfg: Setup) -> Setup {
        let (acceleration, speed) = match self {
            Self::Gentle => (14, 6),
            Self::Standard => (95, 16),
            Self::Fast => return cfg,
        };
        // HLS address 41 uses zero for maximum acceleration.
        cfg.pen_acceleration = match cfg.pen_acceleration {
            0 => acceleration,
            a => a.min(acceleration),
        };
        cfg.pen_speed = cfg.pen_speed.min(speed);
        cfg
    }
}

#[derive(Clone, Copy, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setup {
    pub directions: [i64; 2],
    pub pen_down: u16,
    pub pen_up: u16,
    pub pen_speed: u16,
    pub pen_acceleration: u8,
    /// Bench calibration only. Older configurations keep sequential moves.
    #[serde(default)]
    pub pen_overlap: bool,
    // Older machine.toml files contain this field. Never send it to the servo.
    #[serde(default, rename = "pen_current")]
    _legacy_current: Option<u16>,
}

impl Setup {
    pub fn load() -> Result<Self> {
        let beside_exe = std::env::current_exe()
            .map_err(|e| e.to_string())?
            .with_file_name("machine.toml");
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("machine.toml");
        let path = if beside_exe.is_file() {
            beside_exe
        } else {
            source
        };
        let raw = std::fs::read_to_string(&path)
            .map_err(|e| format!("读取 {} 失败 {e}", path.display()))?;
        Self::parse(&raw)
    }
    pub fn parse(raw: &str) -> Result<Self> {
        let cfg: Self = toml::from_str(raw.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("machine.toml 配置错误 {e}"))?;
        if !cfg.directions.iter().all(|&x| x == 1 || x == -1)
            || cfg.pen_down > 4095
            || cfg.pen_up > 4095
            || !(12..=512).contains(&cfg.pen_down.abs_diff(cfg.pen_up))
            || !(1..=110).contains(&cfg.pen_speed)
            || cfg.pen_acceleration == 255
        {
            return Err("请检查 machine.toml 中的方向、舵机行程与运动参数".into());
        }
        Ok(cfg)
    }
    pub fn goal(self, down: bool) -> u16 {
        if down { self.pen_down } else { self.pen_up }
    }
    pub(crate) fn can_overlap(self) -> bool {
        self.pen_overlap
            && self.pen_acceleration == 0
            && self.pen_speed == 90
            && (self.pen_down, self.pen_up) == (2886, 2934)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Position {
    pub raw: u16,
    pub moving: bool,
    pub torque: bool,
    pub temperature: u8,
    pub volts: f32,
    pub current: i16,
    pub protection: Protection,
    pub peak_current: u16,
    pub peak_speed: u16,
    pub overshoot: u16,
}
fn word(buf: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([buf[at], buf[at + 1]])
}
fn signed(x: u16) -> i16 {
    if x & 0x8000 != 0 {
        -((x & 0x7fff) as i16)
    } else {
        x as i16
    }
}
fn decode(data: &[u8], torque: bool) -> Result<Position> {
    if data.len() != 15 {
        return Err("舵机状态长度异常".into());
    }
    let raw = word(data, 0);
    if raw > 4095 {
        return Err(format!(
            "舵机反馈 {} 超出单圈，请断电重启后复查",
            signed(raw)
        ));
    }
    if data[9] != 0 {
        return Err(format!(
            "舵机异常，状态 0x{:02X}，{:.1} V，{} ℃ · 反馈 56–70 {:02X?}",
            data[9],
            data[6] as f32 / 10.,
            data[7],
            data
        ));
    }
    Ok(Position {
        raw,
        moving: data[10] & 3 != 0 || word(data, 2) & 0x7fff != 0,
        torque,
        volts: data[6] as f32 / 10.,
        temperature: data[7],
        current: signed(word(data, 13)),
        protection: Protection::default(),
        peak_current: word(data, 13) & 0x7fff,
        peak_speed: word(data, 2) & 0x7fff,
        overshoot: 0,
    })
}

fn packet(instruction: u8, addr: u8, data: &[u8]) -> Vec<u8> {
    let mut tx = vec![255, 255, ID, (data.len() + 3) as u8, instruction, addr];
    tx.extend(data);
    tx.push(!crate::bus::sum(&tx[2..]));
    tx
}
fn validate(data: &[u8], len: usize) -> Result<&[u8]> {
    if data.len() != len + 6
        || data[..4] != [255, 255, ID, (len + 2) as u8]
        || crate::bus::sum(&data[2..]) != 255
    {
        return Err("舵机回包地址、长度或校验异常".into());
    }
    if data[4] != 0 {
        return Err(format!("舵机报错 0x{:02X}", data[4]));
    }
    Ok(&data[5..5 + len])
}

fn ttl<T>(p: &mut dyn SerialPort, f: impl FnOnce(&mut dyn SerialPort) -> Result<T>) -> Result<T> {
    p.set_baud_rate(BAUD)
        .map_err(|e| format!("切换 TTL 失败 {e}"))?;
    let result = f(p);
    p.set_baud_rate(TS_BAUD)
        .map_err(|e| format!("恢复 485 波特率失败 {e}"))?;
    result
}

fn exchange(p: &mut dyn SerialPort, tx: &[u8], len: usize) -> Result<Vec<u8>> {
    if p.bytes_to_read().map_err(|e| e.to_string())? != 0 {
        return Err("TTL 总线存在未读数据".into());
    }
    p.write_all(tx).map_err(|e| format!("舵机发送失败 {e}"))?;
    let mut buf = vec![0; len + 6];
    p.read_exact(&mut buf)
        .map_err(|e| format!("舵机 ID 3 未收到完整应答 {e}"))?;
    Ok(validate(&buf, len)?.to_vec())
}
fn read(p: &mut dyn SerialPort, addr: u8, len: u8) -> Result<Vec<u8>> {
    exchange(p, &packet(2, addr, &[len]), len as usize)
}

fn at_goal(here: Position, internal_goal: u16, goal: u16, moving: u8, velocity: u16) -> bool {
    internal_goal == goal
        && moving & 2 == 0
        && here.raw.abs_diff(goal) <= 3
        && signed(velocity).unsigned_abs() <= 2
}
fn inspect_table(b: &[u8], cfg: Setup) -> Result<Position> {
    if b.len() != 71 || b[3..7] != [10, 18, ID, 4] || b[8] != 1 || b[30] != 1 || b[33] != 0 {
        return Err("舵机型号、ID、应答级别、分辨率或位置模式不匹配".into());
    }
    let (min, max) = (word(b, 9), word(b, 11));
    if max > 4095
        || min >= max
        || cfg.pen_up.min(cfg.pen_down) < min
        || cfg.pen_up.max(cfg.pen_down) > max
    {
        return Err("舵机抬落笔目标超出单圈限位".into());
    }
    let mut position = decode(&b[56..], b[40] == 1)?;
    position.protection = Protection::from_table(b);
    // Bit 1 means the position command is still in progress. Bit 0 alone
    // can flicker during a one-count correction at an already reached goal.
    let goal = word(b, 42);
    let correcting = position.torque
        && [cfg.pen_down, cfg.pen_up].contains(&goal)
        && b[66] & 2 == 0
        && word(b, 67) == goal
        && position.raw.abs_diff(goal) <= 4
        && signed(word(b, 58)).unsigned_abs() <= 2;
    if (position.moving && !correcting) || b[40] > 1 || b[64] != 0 {
        return Err("舵机尚未静止或有待执行指令".into());
    }
    if position.raw < cfg.pen_up.min(cfg.pen_down).saturating_sub(32)
        || position.raw > cfg.pen_up.max(cfg.pen_down) + 32
    {
        return Err(format!(
            "舵机当前 {}，请核对 machine.toml 抬落笔位置",
            position.raw
        ));
    }
    Ok(position)
}
pub(crate) fn inspect(port: &mut dyn SerialPort, cfg: Setup) -> Result<Position> {
    ttl(port, |p| inspect_table(&read(p, 0, 71)?, cfg))
}
// Split the writes on either side of 44..45. The first configures the
// profile speed. Only the second carries a position and starts motion.
fn speed_packet(cfg: Setup) -> Vec<u8> {
    packet(3, 46, &cfg.pen_speed.to_le_bytes())
}
fn timeout(cfg: Setup, distance: u16) -> Duration {
    let ramp = if cfg.pen_acceleration == 0 {
        0.
    } else {
        f64::from(cfg.pen_speed) / f64::from(cfg.pen_acceleration)
    };
    Duration::from_secs_f64(1.0 + f64::from(distance) / (50. * f64::from(cfg.pen_speed)) + ramp)
}
fn goal_packet(cfg: Setup, down: bool) -> Vec<u8> {
    let [lo, hi] = cfg.goal(down).to_le_bytes();
    packet(3, 41, &[cfg.pen_acceleration, lo, hi])
}

// The first, blocking pen command has already verified the model, limits,
// and motion profile. Keep a single owner for both baud rates during travel.
pub(crate) fn start_move(port: &mut dyn SerialPort, cfg: Setup, down: bool) -> Result<()> {
    ttl(port, |p| {
        exchange(p, &goal_packet(cfg, down), 0).map(|_| ())
    })
}

fn progress_frame(b: &[u8], cfg: Setup, down: bool) -> Result<(Position, bool)> {
    if b.len() != 31 {
        return Err("舵机反馈长度异常".into());
    }
    let here = decode(&b[16..], b[0] == 1)?;
    let goal = cfg.goal(down);
    if !here.torque
        || b[1] != cfg.pen_acceleration
        || word(b, 2) != goal
        || word(b, 6) != cfg.pen_speed
        || b[24] != 0
        || here.raw < cfg.pen_down.min(cfg.pen_up).saturating_sub(12)
        || here.raw > cfg.pen_down.max(cfg.pen_up) + 12
    {
        return Err(format!(
            "换笔指令与回读不符，目标 {goal}，反馈 {}",
            here.raw
        ));
    }
    Ok((here, at_goal(here, word(b, 27), goal, b[26], word(b, 18))))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Transfer {
    Clearance,
    Reverse,
    Settle(bool),
}
pub(crate) fn progress(
    port: &mut dyn SerialPort,
    cfg: Setup,
    task: Transfer,
    stop: &AtomicBool,
) -> Result<(Position, bool)> {
    ttl(port, |p| {
        let start = Instant::now();
        let down = task == Transfer::Settle(true);
        let mut hits = 0;
        loop {
            if stop.load(Ordering::SeqCst) {
                return Err("换笔已中止".into());
            }
            let (here, stable) = progress_frame(&read(p, 40, 31)?, cfg, down)?;
            match task {
                Transfer::Clearance if here.raw >= cfg.pen_down + 12 => return Ok((here, true)),
                Transfer::Reverse => {
                    // A single TTL visit, even when lowering during a moving XY segment.
                    if here.raw < cfg.pen_down + 22 {
                        return Ok((here, false));
                    }
                    if stop.load(Ordering::SeqCst) {
                        return Err("换笔已中止".into());
                    }
                    exchange(p, &goal_packet(cfg, true), 0)?;
                    return Ok((here, true));
                }
                Transfer::Settle(_) if stable => {
                    hits += 1;
                    if hits == 3 {
                        return Ok((here, true));
                    }
                }
                _ => hits = 0,
            }
            if start.elapsed() > Duration::from_secs(1) {
                return Err("换笔过程中舵机未到位".into());
            }
        }
    })
}

pub(crate) fn position(
    port: &mut dyn SerialPort,
    cfg: Setup,
    down: bool,
    cancel: &AtomicBool,
) -> Result<Position> {
    ttl(port, |p| {
        let table = read(p, 0, 71)?;
        let current = inspect_table(&table, cfg)?;
        let goal = cfg.goal(down);
        if cancel.load(Ordering::SeqCst) {
            return Err("动作已中止".into());
        }
        if word(&table, 46) != cfg.pen_speed {
            exchange(p, &speed_packet(cfg), 0)?;
            if cancel.load(Ordering::SeqCst) {
                return Err("动作已中止".into());
            }
        }
        // Writing target position enables torque. Never enable it on an old target.
        exchange(p, &goal_packet(cfg, down), 0)?;
        let start = Instant::now();
        let limit = timeout(cfg, current.raw.abs_diff(goal));
        let mut stable = 0;
        let mut peak = 0;
        let mut peak_speed = 0;
        let mut overshoot = 0;
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err("舵机动作已中止".into());
            }
            let b = read(p, 40, 31)?;
            let mut here = decode(&b[16..], b[0] == 1)?;
            here.protection = Protection {
                goal_current: word(&b, 4),
                ..current.protection
            };
            peak = peak.max(here.current.unsigned_abs());
            here.peak_current = peak;
            peak_speed = peak_speed.max(here.peak_speed);
            here.peak_speed = peak_speed;
            overshoot = overshoot.max(if goal > current.raw {
                here.raw.saturating_sub(goal)
            } else {
                goal.saturating_sub(here.raw)
            });
            here.overshoot = overshoot;
            if !here.torque
                || b[1] != cfg.pen_acceleration
                || word(&b, 2) != goal
                || word(&b, 6) != cfg.pen_speed
                || here.raw < current.raw.min(goal).saturating_sub(12)
                || here.raw > current.raw.max(goal) + 12
            {
                return Err(format!(
                    "舵机跟随异常，目标 {goal}，反馈 {}，电流原值 {}，速度峰值 {peak_speed}，越过目标 {overshoot}，加速度回读 {}，速度设置回读 {}",
                    here.raw,
                    here.current,
                    b[1],
                    word(&b, 6)
                ));
            }
            // Bit 1 confirms the trajectory is finished. Bit 0 can blink
            // during a one-count correction. Require three close samples.
            if at_goal(here, word(&b, 27), goal, b[26], word(&b, 18)) {
                stable += 1;
                if stable >= 3 {
                    return Ok(here);
                }
            } else {
                stable = 0;
            }
            if start.elapsed() > limit {
                return Err(format!("舵机到位超时，目标 {goal}，反馈 {}", here.raw));
            }
            // Each unicast reply already takes >3 ms at 115200 baud.
            // Poll again without an extra Windows sleep. Still require
            // three independent, settled replies with the correct target.
        }
    })
}
pub(crate) fn release(port: &mut dyn SerialPort) -> Result<()> {
    ttl(port, |p| {
        let _ = p.clear(serialport::ClearBuffer::Input);
        exchange(p, &packet(3, 40, &[0]), 0)?;
        if read(p, 40, 1)?[0] != 0 {
            return Err("舵机扭矩关闭未确认".into());
        }
        Ok(())
    })
}

#[cfg(test)]
pub(crate) const TEST_SETUP: &str = "directions = [1,1]
pen_up = 2934
pen_down = 2886
pen_speed = 6
pen_acceleration = 14";

#[cfg(test)]
mod tests {
    use super::*;
    const CONFIG: &str = TEST_SETUP;
    #[test]
    fn packets_match_hardware_and_errors_are_rejected() {
        assert_eq!(packet(2, 56, &[2]), [255, 255, 3, 4, 2, 56, 2, 0xbc]);
        let rx = [255, 255, 3, 4, 0, 0x46, 0x0b, 0xa7];
        assert_eq!(word(validate(&rx, 2).unwrap(), 0), 2886);
        for i in 0..rx.len() {
            let mut bad = rx;
            bad[i] ^= 1;
            assert!(validate(&bad, 2).is_err());
            assert!(validate(&rx[..i], 2).is_err());
        }
        assert_eq!(signed(0x8007), -7);
    }
    #[test]
    fn holding_correction_is_not_a_pending_move() {
        let cfg = Setup::parse(CONFIG).unwrap();
        let mut table = [0; 71];
        table[3..7].copy_from_slice(&[10, 18, 3, 4]);
        table[8] = 1;
        table[11..13].copy_from_slice(&4095u16.to_le_bytes());
        table[30] = 1;
        table[13..16].copy_from_slice(&[80, 160, 80]);
        table[19] = 12;
        table[28..30].copy_from_slice(&1000u16.to_le_bytes());
        table[44] = 64;
        table[40] = 1;
        table[42..44].copy_from_slice(&cfg.pen_down.to_le_bytes());
        table[56..58].copy_from_slice(&(cfg.pen_down + 1).to_le_bytes());
        table[58..60].copy_from_slice(&0x8001u16.to_le_bytes());
        table[62] = 120;
        table[63] = 33;
        table[66] = 1;
        table[67..69].copy_from_slice(&cfg.pen_down.to_le_bytes());
        assert!(inspect_table(&table, cfg).is_ok());
        table[66] = 3;
        assert!(inspect_table(&table, cfg).is_err());
        table[66] = 1;
        table[40] = 0;
        assert!(inspect_table(&table, cfg).is_err());
    }
    #[test]
    fn no_wrap_no_unbounded_slew() {
        let mut data = [0x46, 0x0b, 0, 0, 0, 0, 120, 32, 0, 0, 0, 0x46, 0x0b, 1, 0];
        assert_eq!(decode(&data, false).unwrap().raw, 2886);
        data[1] = 0x3b;
        assert!(decode(&data, false).is_err());
        let cfg = Setup::parse(CONFIG).unwrap();
        let tx = goal_packet(cfg, false);
        assert_eq!(tx[5], 41);
        assert_eq!(word(&tx, 7), cfg.pen_up);
        assert_eq!(tx.len(), 10);
        let speed = speed_packet(cfg);
        assert_eq!((speed[5], word(&speed, 6)), (46, cfg.pen_speed));
        assert_eq!(crate::bus::sum(&tx[2..]), 255);
        assert!(Setup::parse(&CONFIG.replace("pen_speed = 6", "pen_speed = 0")).is_err());
    }
    #[test]
    fn arrival_requires_the_goal_and_settled_velocity() {
        let here = Position {
            raw: 2933,
            moving: true,
            torque: true,
            volts: 12.,
            temperature: 32,
            current: 2,
            protection: Protection::default(),
            peak_current: 2,
            peak_speed: 0,
            overshoot: 0,
        };
        assert!(at_goal(here, 2934, 2934, 1, 0x8002));
        assert!(!at_goal(here, 2934, 2934, 3, 0));
        assert!(!at_goal(here, 2930, 2934, 0, 0));
        assert!(!at_goal(here, 2934, 2934, 0, 3));
        assert!(!at_goal(here, 2886, 2886, 0, 0));
    }

    #[test]
    fn pen_profiles_write_only_acceleration_position_and_speed() {
        let base = Setup {
            pen_acceleration: 115,
            pen_speed: 18,
            ..Setup::parse(CONFIG).unwrap()
        };
        for (profile, acc, speed) in [
            (PenProfile::Gentle, 14, 6),
            (PenProfile::Standard, 95, 16),
            (PenProfile::Fast, 115, 18),
        ] {
            let tuned = profile.apply(base);
            assert_eq!(PenProfile::from_byte(profile as u8), profile);
            for down in [true, false] {
                let tx = goal_packet(tuned, down);
                let rate = speed_packet(tuned);
                assert_eq!(
                    (tx[5], tx.len(), tx[6], word(&tx, 7)),
                    (41, 10, acc, base.goal(down))
                );
                assert_eq!((rate[5], rate.len(), word(&rate, 6)), (46, 9, speed));
                assert_eq!(crate::bus::sum(&rate[2..]), 255);
                assert_eq!(crate::bus::sum(&tx[2..]), 255);
            }
            let custom = profile.apply(Setup {
                pen_acceleration: 8,
                pen_speed: 4,
                ..base
            });
            assert_eq!((custom.pen_acceleration, custom.pen_speed), (8, 4));
        }
        assert!(Setup::parse(&CONFIG.replace("acceleration = 14", "acceleration = 254")).is_ok());
        assert!(Setup::parse(&CONFIG.replace("acceleration = 14", "acceleration = 255")).is_err());
    }

    #[test]
    fn electrical_samples_are_telemetry_and_hls_faults_still_stop() {
        let mut d = [0; 15];
        d[6] = 170;
        d[7] = 140;
        d[13..].copy_from_slice(&0x808du16.to_le_bytes());
        let pos = decode(&d, true).unwrap();
        assert_eq!((pos.volts, pos.temperature, pos.current), (17., 140, -141));
        for status in [1, 2, 4, 8, 12] {
            d[9] = status;
            assert!(decode(&d, true).is_err());
        }
        let old = Setup::parse(&format!("{CONFIG}\npen_current = 64")).unwrap();
        let current = Setup::parse(CONFIG).unwrap();
        assert_eq!(goal_packet(old, true), goal_packet(current, true));
        assert_eq!(speed_packet(old), speed_packet(current));
    }

    #[test]
    fn hls_max_acceleration_and_speed_are_encoded_without_dividing_by_zero() {
        let top = Setup::parse(
            &CONFIG
                .replace("acceleration = 14", "acceleration = 0")
                .replace("speed = 6", "speed = 110"),
        )
        .unwrap();
        assert_eq!(goal_packet(top, true)[6], 0);
        assert_eq!(word(&speed_packet(top), 6), 110);
        assert!(timeout(top, 48) > Duration::from_secs(1));
        assert!(timeout(top, 48) < Duration::from_secs(2));
        assert_eq!(PenProfile::Standard.apply(top).pen_acceleration, 95);
        assert_eq!(PenProfile::Gentle.apply(top).pen_acceleration, 14);
        assert_eq!(PenProfile::Fast.apply(top).pen_acceleration, 0);
        assert!(Setup::parse(&CONFIG.replace("speed = 6", "speed = 111")).is_err());
    }
}
