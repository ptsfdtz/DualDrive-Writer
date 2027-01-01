//! A4 paper coordinates in mm, +Y down. Angles use the CAD (+Y up) convention.
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct P(pub f32, pub f32);
pub const CENTER: P = P(148.5, 105.);
pub const BASES: [P; 2] = [P(98.5, -150.), P(198.5, -150.)];

impl P {
    fn distance(self, b: P) -> f32 { (self.0-b.0).hypot(self.1-b.1) }
    pub fn elbows(self) -> Option<[P;2]> {
        if !(0.0..=297.).contains(&self.0) || !(0.0..=210.).contains(&self.1) {return None}
        let mut result=BASES;
        for (i, base) in BASES.iter().enumerate() {
            let (x,y)=(self.0-base.0,self.1-base.1);
            let d=self.distance(*base);
            if !(80.0..440.).contains(&d) { return None }
            let a=(d*d+180.*180.-260.*260.)/(2.*d*d);
            let b=(180.*180./(d*d)-a*a).sqrt()*[1.,-1.][i];
            result[i]=P(base.0+a*x-b*y,base.1+a*y+b*x);
        }
        Some(result)
    }
    pub fn angles(self)->[f32;2] {
        let e=self.elbows().unwrap();
        std::array::from_fn(|i|{
            let a=(BASES[i].1-e[i].1).atan2(e[i].0-BASES[i].0).to_degrees();
            // Keep each joint continuous through its horizontal position.
            if i==0 && a>0. {a-360.} else {a}
        })
    }
}

#[derive(Clone,Copy)]
struct Move { to:P, ink:bool }
pub struct Motion {
    pub pen:P,
    pub down:bool,
    pub speed:f32,
    pub step:f32,
    pub paused:bool,
    pub ink:Vec<(P,P)>,
    queue: VecDeque<Move>,
}
impl Default for Motion {
    fn default()->Self {Self{pen:CENTER,down:false,speed:60.,step:5.,paused:false,ink:vec![],queue:VecDeque::new()}}
}
impl Motion {
    pub fn busy(&self)->bool { !self.queue.is_empty() }
    pub fn stop(&mut self){ self.queue.clear(); self.down=false; self.paused=false; }
    pub fn go(&mut self,to:P)->bool{
        if self.busy() || to.elbows().is_none() {return false}
        self.queue.push_back(Move{to,ink:self.down});
        true
    }
    pub fn demo(&mut self) {
        if self.busy(){return}
        self.down=false;
        // Five strokes of 永. Travel to the start of each stroke with the pen up.
        for path in [
            &[(135.,36.),(160.,48.)][..],
            &[(117.,66.),(151.,62.),(151.,168.),(135.,155.)],
            &[(93.,97.),(130.,91.),(121.,113.),(107.,132.),(85.,148.)],
            &[(201.,72.),(181.,90.),(157.,104.)],
            &[(151.,83.),(165.,107.),(183.,128.),(210.,147.)],
        ] {
            for (i,&(x,y)) in path.iter().enumerate(){
                self.queue.push_back(Move{to:P(x,y),ink:i!=0});
            }
        }
        self.queue.push_back(Move{to:CENTER,ink:false});
    }
    pub fn tick(&mut self,seconds:f32) {
        if self.paused {return}
        let mut budget=self.speed*seconds.clamp(0.,0.05);
        while let Some(&Move{to,ink})=self.queue.front() {
            self.down=ink;
            let start=self.pen;
            let d=start.distance(to);
            if d<=budget {
                self.pen=to;
                self.queue.pop_front();
            } else {
                let f=budget/d;
                self.pen=P(start.0+(to.0-start.0)*f,start.1+(to.1-start.1)*f);
            }
            if ink && self.pen!=start {
                // Replace the last segment during interpolation, never bridge pen-up travel.
                if self.ink.len()>=10000 { self.stop(); return }
                self.ink.push((start,self.pen));
            }
            if d>budget {break}
            budget-=d;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cad_grid(){
        for x in 0..=297 { for y in 0..=210 {
            let p=P(x as f32,y as f32);
            for (elbow,b) in p.elbows().unwrap().iter().zip(BASES) {
                assert!((elbow.distance(b)-180.).abs()<0.001);
                assert!((elbow.distance(p)-260.).abs()<0.001);
            }
        }}
        let [l,r]=CENTER.elbows().unwrap();
        assert!(l.0<0. && r.0>297.);
        assert!((l.0+r.0-297.).abs()<0.001);
    }
    #[test]
    fn limit_pause_and_stop(){
        let mut m=Motion::default();
        for p in [P(-1.,0.),P(0.,211.),P(f32::NAN,3.),P(298.,0.)]{assert!(!m.go(p))}
        assert!(m.go(P(0.,0.)));
        assert!(!m.go(CENTER));
        m.tick(1.);
        assert!((m.pen.distance(CENTER)-3.).abs()<0.001);
        let p=m.pen;
        m.paused=true;
        m.tick(0.05);
        m.stop();
        m.tick(0.05);
        assert_eq!(m.pen,p);
        assert!(!m.busy() && !m.down && !m.paused && m.ink.is_empty());
    }
    #[test]
    fn demo_lifts_between_strokes(){
        let mut m=Motion::default();
        m.demo();
        for _ in 0..2000 {m.tick(0.016)}
        assert_eq!(m.pen,CENTER);
        assert!(!m.busy() && !m.down);
        assert_eq!(m.ink[0].0,P(135.,36.));
        assert_eq!(m.ink.windows(2).filter(|s|s[0].1!=s[1].0).count(),4);
    }
}
