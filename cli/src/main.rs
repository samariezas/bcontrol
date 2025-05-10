use std::{env, sync::mpsc::{self, Receiver, Sender}, thread::JoinHandle, time::Duration};
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use ratatui::{layout::{Constraint, Layout}, widgets::{Block, Borders, Paragraph}, DefaultTerminal, Frame};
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
        assert!(self.bytes_left_to_read() == 0);
        if crc16(&self.buffer) != crc {
            return None
        }
        Some(Packet(self.buffer))
    }
}

struct Packet(Vec<u8>);

#[derive(Debug)]
enum ReadError {
    BadStartByte,
    BadCRC,
}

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

struct AppState {
    frequency_decihertz: u32,
    clock_running: bool,
    jump: bool,
    load: bool,
    clear: bool,
    output: bool,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            frequency_decihertz: 10,
            clock_running: false,
            jump: false,
            load: false,
            clear: false,
            output: false,
        }
    }
}

struct App {
    state: AppState,
    counter: usize,
    port: Box<dyn SerialPort>,
    serial_rx: Receiver<Result<Packet, ReadError>>,
    serial_tx: Sender<Packet>,
    reader_thread: JoinHandle<()>,
    writer_thread: JoinHandle<()>,
}

impl App {
    fn reader_thread_entry(tx: Sender<Result<Packet, ReadError>>, mut port: Box<dyn SerialPort>) {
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
                ([], s) => {
                    println!("Empty");
                    s
                },
                ([0xA1], ReaderState::WaitingForStarterByte) => ReaderState::WaitingForSize,
                ([starter_byte], ReaderState::WaitingForStarterByte) => {
                    tx.send(Err(ReadError::BadStartByte)).unwrap();
                    ReaderState::WaitingForStarterByte
                },
                ([size], ReaderState::WaitingForSize) => {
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
                        tx.send(packet.finalize(&crc).ok_or(ReadError::BadCRC)).unwrap();
                        ReaderState::WaitingForStarterByte
                    }
                },
                (data, state) => panic!("Invalid state: {:?} {:?}", data, state),
            };
            reader_state = new_state;
        }
    }

    fn writer_thread_entry(rx: Receiver<Packet>, mut port: Box<dyn SerialPort>) {
        loop {
            let packet = rx.recv().unwrap();
            let mut packet_data: Vec<u8> = Vec::with_capacity(packet.0.len() + 4);
            packet_data.push(0xA1);
            packet_data.push(TryInto::try_into(packet.0.len()).unwrap());
            packet_data.extend(packet.0);
            let crc = crc16(&packet_data);
            packet_data.push((crc & 0xff) as u8);
            packet_data.push(((crc >> 8) & 0xff) as u8);
            port.write_all(&packet_data).unwrap();
        }
    }

    fn new(port: Box<dyn SerialPort>) -> Self {
        let port_rx = port.try_clone().unwrap();
        let port_tx = port.try_clone().unwrap();
        let (writer_tx, writer_rx) = mpsc::channel();
        let (reader_tx, reader_rx) = mpsc::channel();
        let reader_thread = std::thread::spawn(move || { Self::reader_thread_entry(reader_tx, port_rx); });
        let writer_thread = std::thread::spawn(move || { Self::writer_thread_entry(writer_rx, port_tx); });
        Self {
            state: AppState::default(),
            counter: 0,
            port,
            serial_rx: reader_rx,
            serial_tx: writer_tx,
            reader_thread,
            writer_thread,
        }
    }

    fn run(mut self, mut terminal: DefaultTerminal) -> std::io::Result<()> {
        loop {
            terminal.draw(|frame| self.draw(frame))?;
            while let Ok(v) = self.serial_rx.try_recv() {
                if v.is_ok() {
                    self.counter += 1;
                }
            }
            match event::poll(Duration::from_millis(50)) {
                Ok(true) => { 
                    if let Event::Key(key) = event::read()? {
                        if key.kind == KeyEventKind::Press {
                            match key.code {
                                KeyCode::Char('q') => break Ok(()),
                                KeyCode::Char('s') => {
                                    self.serial_tx.send(Packet ( vec![0x1] )).unwrap();
                                },
                                KeyCode::Char('t') => {
                                    self.state.clock_running = !self.state.clock_running;
                                    self.serial_tx.send(Packet ( vec![
                                        0x3,
                                        if self.state.clock_running { 1 } else { 0 },
                                        0x0,
                                        0x0,
                                        0x0,
                                        0x0
                                    ] )).unwrap();
                                },
                                _ => {},
                            }
                        }
                    }
                },
                Ok(false) => {},
                Err(_) => todo!(),
            }
        }
    }

    fn draw(&self, frame: &mut Frame) {
        let vertical = Layout::vertical([
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(1),
        ]);
        let [
            frequency,
            signals,
            help
        ] = vertical.areas(frame.area());

        let signals_areas = Layout::horizontal([
            Constraint::Fill(1),
            Constraint::Fill(1),
            Constraint::Fill(1),
            Constraint::Fill(1),
            Constraint::Fill(1),
        ]);

        let [
            sig1,
            sig2,
            sig3,
            sig4,
            sig5,
        ] = signals_areas.areas(signals);

        let p = Paragraph::new(format!("{}", self.counter));
        let freq_block = Block::new().borders(Borders::ALL);
        frame.render_widget(p.block(freq_block), frequency);
        
        frame.render_widget(Block::new().borders(Borders::ALL), sig1);
        frame.render_widget(Block::new().borders(Borders::ALL), sig2);
        frame.render_widget(Block::new().borders(Borders::ALL), sig3);
        frame.render_widget(Block::new().borders(Borders::ALL), sig4);
        frame.render_widget(Block::new().borders(Borders::ALL), sig5);
        frame.render_widget("(Q)uit (S)tep (C)lock (O)E (J)MP", help);
    }
}

fn main() {
    let mut args = env::args().into_iter();
    _ = args.next();
    let serialport_device = args.next().expect("Specify serialport in arguments");
    let mut serialport = serialport::new(serialport_device, 115200)
        .open()
        .expect("Failed to open serial port");

    let app = App::new(serialport);
    let mut terminal = ratatui::init();
    app.run(terminal).unwrap();
    //loop {
    //    terminal.draw(render).unwrap();
    //    if matches!(event::read().unwrap(), Event::Key(_)) {
    //        break;
    //    }
    //    let packet = rx.recv().unwrap();
    //    print!("{}", std::str::from_utf8(&packet.unwrap().0).unwrap());
    //}
    ratatui::restore();
}
