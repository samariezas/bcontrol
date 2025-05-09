use std::{env, sync::mpsc::{self, Sender}};
use serialport::{self, SerialPort};

#[derive(Debug)]
struct IncompletePacket {
    expected_size: usize,
    buffer: Vec<u8>,
}

fn crc16(data: &[u8]) -> u16 {
    const POLYNOMIAL: u16 = 0x3D65;
    let mut crc_value: u16 = 0x0000;
    for b in data {
        let mut b = *b;
        for _ in 0..8 {
            let comb = ((crc_value & 0x8000) >> 8) ^ ((b as u16) & 0x80);
            if comb != 0 {
                crc_value = (crc_value << 1) ^ POLYNOMIAL;
            } else {
                crc_value = crc_value << 1;
            }
            b <<= 1;
        }
    }
	return !crc_value;
}

impl IncompletePacket {
    fn new(expected_size: usize) -> Self {
        Self {
            expected_size,
            buffer: Vec::with_capacity(expected_size),
        }
    }

    fn bytes_left_to_read(&self) -> usize {
        self.expected_size.checked_sub(self.buffer.len()).unwrap_or(0)
    }

    fn push_new_bytes(&mut self, data: &[u8]) {
        if data.len() > self.bytes_left_to_read() {
            panic!("Pushing too many bytes");
        }
        self.buffer.extend(data);
    }

    fn finalize(self, crc: &[u8]) -> Option<Packet> {
        let crc: u16 = (crc[0] as u16) | ((crc[1] as u16) << 8);
        if self.bytes_left_to_read() != 0 || crc16(&self.buffer) != crc {
            return None
        }
        Some(Packet(self.buffer))
    }
}

struct Packet(Vec<u8>);

fn reader_thread_entry(tx: Sender<Packet>, mut port: Box<dyn SerialPort>) {
    #[derive(Debug)]
    enum ReaderState {
        WaitingForStarterByte,
        WaitingForSize,
        BytesRemainingToRead(IncompletePacket),
        WaitingForCRC(IncompletePacket, Vec<u8>),
    }


    impl ReaderState {
        fn get_expected_length(&self) -> usize {
            match self {
                ReaderState::WaitingForStarterByte => 1,
                ReaderState::WaitingForSize => 1,
                ReaderState::BytesRemainingToRead(packet) => packet.bytes_left_to_read(),
                ReaderState::WaitingForCRC(_, crc) => (2 as usize).checked_sub(crc.len()).unwrap_or(0),
            }
        }
    }
    
    const BUFFER_LEN: usize = 256;
    let mut reader_state = ReaderState::WaitingForStarterByte;
    let mut buffer: [u8; BUFFER_LEN] = [0; BUFFER_LEN];
    loop {
        let len_to_read = reader_state.get_expected_length();
        let dest_slice = &mut buffer[0..len_to_read];
        let len = match port.read(dest_slice) {
            Ok(len) => len,
            Err(_) => continue,
        };
        let new_state = match (&dest_slice[0..len], reader_state) {
            ([], s) => { println!("Empty"); s },
            ([0xA1], ReaderState::WaitingForStarterByte) => ReaderState::WaitingForSize,
            ([starter_byte], ReaderState::WaitingForStarterByte) => {
                println!("Bad starter byte: {}", *starter_byte);
                ReaderState::WaitingForSize
            }
            ([size], ReaderState::WaitingForSize) => {
                println!("Size: {}", size);
                ReaderState::BytesRemainingToRead(IncompletePacket::new(Into::into(*size)))
            },
            (data, ReaderState::BytesRemainingToRead(mut packet)) => {
                packet.push_new_bytes(data);
                if packet.bytes_left_to_read() != 0 {
                    ReaderState::BytesRemainingToRead(packet)
                } else {
                    ReaderState::WaitingForCRC(packet, Vec::with_capacity(2))
                }
            },
            (data, ReaderState::WaitingForCRC(packet, mut crc)) => {
                crc.extend(data);
                assert!(crc.len() <= 2);
                if crc.len() < 2 {
                    ReaderState::WaitingForCRC(packet, crc)
                } else {
                    println!("Data: {:?}", packet.buffer);
                    if let Some(v) = packet.finalize(&crc) {
                        tx.send(v).unwrap();
                    } else {
                        println!("BAD");
                    }
                    ReaderState::WaitingForStarterByte
                }
            },
            (data, state) => panic!("Invalid state: {:?} {:?}", data, state),
        };
        reader_state = new_state;
    }
}

fn main() {
    let mut args = env::args().into_iter();
    _ = args.next();
    let serialport_device = args.next().expect("Specify serialport in arguments");
    let serialport = serialport::new(serialport_device, 115200).open().expect("Failed to open serial port");
    let (tx, rx) = mpsc::channel();
    let reader_thread = std::thread::spawn(move || { reader_thread_entry(tx, serialport); });
    
    loop {
        let packet = rx.recv().unwrap();
        print!("{}", std::str::from_utf8(&packet.0).unwrap());
    }

    _ = reader_thread.join();
}
