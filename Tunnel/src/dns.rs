use crate::wire;
use hickory_proto::{
    op::{Message, MessageType, OpCode, ResponseCode},
    rr::{DNSClass, RData, Record, RecordType, rdata::A},
};
use std::{
    collections::HashMap,
    io,
    net::{IpAddr, Ipv4Addr},
    sync::Arc,
};

const POOL: u32 = Ipv4Addr::new(198, 18, 0, 0).to_bits();
const FIRST: u32 = POOL + 2;
const END: u32 = Ipv4Addr::new(198, 19, 255, 252).to_bits();

#[derive(Default)]
pub(crate) struct Dns {
    names: Vec<Arc<str>>,
    addresses: HashMap<Arc<str>, Ipv4Addr>,
}

impl Dns {
    pub fn lookup(&self, ip: IpAddr) -> io::Result<Option<String>> {
        if let IpAddr::V4(ip) = ip
            && ip.to_bits() >> 17 == POOL >> 17
        {
            let index = ip
                .to_bits()
                .checked_sub(FIRST)
                .ok_or(io::ErrorKind::NotFound)?;
            return self
                .names
                .get(index as usize)
                .map(|name| Some(name.to_string()))
                .ok_or(io::ErrorKind::NotFound.into());
        }
        Ok(None)
    }

    fn allocate(&mut self, name: String) -> Option<Ipv4Addr> {
        if let Some(ip) = self.addresses.get(name.as_str()) {
            return Some(*ip);
        }
        let bits = FIRST + self.names.len() as u32;
        if bits >= END {
            return None;
        }
        let ip = Ipv4Addr::from_bits(bits);
        let name: Arc<str> = name.into();
        self.names.push(name.clone());
        self.addresses.insert(name, ip);
        Some(ip)
    }

    pub fn answer(&mut self, bytes: &[u8]) -> Option<Vec<u8>> {
        let request = Message::from_vec(bytes).ok()?;
        let [query] = request.queries.as_slice() else {
            return None;
        };
        if request.metadata.message_type != MessageType::Query
            || request.metadata.op_code != OpCode::Query
            || query.query_class() != DNSClass::IN
        {
            return None;
        }
        let mut reply = Message::new(request.metadata.id, MessageType::Response, OpCode::Query);
        reply.metadata.recursion_desired = request.metadata.recursion_desired;
        reply.metadata.recursion_available = true;
        reply.add_query(query.clone());
        if query.query_type() == RecordType::A {
            let domain = query
                .name()
                .to_ascii()
                .trim_end_matches('.')
                .to_ascii_lowercase();
            if !wire::valid_domain(&domain) {
                reply.metadata.response_code = ResponseCode::FormErr;
            } else if let Some(ip) = self.allocate(domain) {
                reply.add_answer(Record::from_rdata(query.name().clone(), 5, RData::A(A(ip))));
            } else {
                reply.metadata.response_code = ResponseCode::ServFail;
            }
        }
        reply.to_vec().ok()
    }
}
