use std::{env, error::Error, sync::mpsc::{self, Receiver, SendError, Sender}, thread::JoinHandle, time::Duration};
use ratatui::{crossterm::event::{self, Event, KeyCode, KeyEventKind}, layout::{Constraint, Layout, Rect}, style::{Color, Style}, text::Span, widgets::{Block, Borders, Paragraph, Wrap}, DefaultTerminal, Frame};
use serialport::{self, SerialPort};
use tui_input::{backend::crossterm::EventHandler, Input};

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
    increment: bool,
    jump: bool,
    clear: bool,
    output: bool,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            frequency_decihertz: 10,
            clock_running: false,
            increment: false,
            jump: false,
            clear: false,
            output: false,
        }
    }
}

#[derive(PartialEq, Eq)]
enum InputMode {
    Normal,
    Editing,
}

struct App {
    state: AppState,
    error_counter: usize,
    packet_counter: usize,
    _port: Box<dyn SerialPort>,
    serial_rx: Receiver<Result<Packet, ReadError>>,
    serial_tx: Sender<TxPacket>,
    reader_thread: JoinHandle<()>,
    writer_thread: JoinHandle<()>,
    input: Input,
    input_mode: InputMode,
}

enum TxPacket {
    ToggleClock,
    ChangeFrequency(u32),
    ToggleClockEnable,
    ToggleJump,
    ToggleIncrement,
    ToggleClear,
    ToggleOutput,
}

impl TxPacket {
    fn encode(&self) -> Packet {
        match self {
            Self::ToggleClock => Packet(vec![1]),
            Self::ChangeFrequency(new_val) => {
                let mut p = Vec::new();
                p.push(2);
                p.extend(new_val.to_le_bytes());
                Packet(p)
            },
            Self::ToggleClockEnable => Packet(vec![3]),
            Self::ToggleJump => Packet(vec![4]),
            Self::ToggleIncrement => Packet(vec![5]),
            Self::ToggleClear => Packet(vec![6]),
            Self::ToggleOutput => Packet(vec![7]),
        }
    }
}

impl App {
    fn reader_thread_wrap(tx: Sender<Result<Packet, ReadError>>, mut port: Box<dyn SerialPort>) -> Result<(), SendError<Result<Packet, ReadError>>> {
        const BUFFER_LEN: usize = 256;
        let mut reader_state = ReaderState::WaitingForStarterByte;
        let mut buffer: [u8; BUFFER_LEN] = [0; BUFFER_LEN];
        loop {
            let len_to_read = reader_state.get_expected_length();
            let dest_slice = &mut buffer[0..len_to_read];
            let len = match port.read(dest_slice) {
                Ok(0) => return Ok(()),
                Ok(len) => len,
                Err(_) => continue,
            };
            let new_state = match (&dest_slice[0..len], reader_state) {
                ([], s) => {
                    s
                },
                ([0xA1], ReaderState::WaitingForStarterByte) => ReaderState::WaitingForSize,
                ([_], ReaderState::WaitingForStarterByte) => {
                    tx.send(Err(ReadError::BadStartByte))?;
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
                        tx.send(packet.finalize(&crc).ok_or(ReadError::BadCRC))?;
                        ReaderState::WaitingForStarterByte
                    }
                },
                (data, state) => panic!("Invalid state: {:?} {:?}", data, state),
            };
            reader_state = new_state;
        }
    }

    fn reader_thread_entry(tx: Sender<Result<Packet, ReadError>>, port: Box<dyn SerialPort>) {
        let _ = Self::reader_thread_wrap(tx, port);
    }

    fn writer_thread_wrap(rx: Receiver<TxPacket>, mut port: Box<dyn SerialPort>) -> Result<(), Box<dyn Error>> {
        loop {
            let packet = rx.recv()?.encode();
            let mut packet_data: Vec<u8> = Vec::with_capacity(packet.0.len() + 4);
            packet_data.push(0xA1);
            packet_data.push(TryInto::try_into(packet.0.len()).unwrap());
            packet_data.extend(packet.0);
            let crc = crc16(&packet_data);
            packet_data.push((crc & 0xff) as u8);
            packet_data.push(((crc >> 8) & 0xff) as u8);
            port.write_all(&packet_data)?;
        }
    }

    fn writer_thread_entry(rx: Receiver<TxPacket>, port: Box<dyn SerialPort>) {
        let _ = Self::writer_thread_wrap(rx, port);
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
            error_counter: 0,
            packet_counter: 0,
            _port: port,
            serial_rx: reader_rx,
            serial_tx: writer_tx,
            reader_thread,
            writer_thread,
            input: Input::default(),
            input_mode: InputMode::Normal,
        }
    }

    fn parse_status_packet(packet: &Packet) -> Option<AppState> {
        let packet = packet.0.clone();
        let frequency_decihertz = packet
            .get(0..4)
            .map(|s| u32::from_le_bytes(s.try_into().unwrap()))?;
        let clock_running: bool = *(packet.get(4)?) != 0;
        let increment: bool = *(packet.get(5)?) != 0;
        let jump: bool = *(packet.get(6)?) != 0;
        let clear: bool = *(packet.get(7)?) != 0;
        let output: bool = *(packet.get(8)?) != 0;
        Some(AppState {
            frequency_decihertz,
            clock_running,
            increment,
            jump,
            clear,
            output
        })
    }

    fn handle_all_incoming_packets(&mut self) -> bool {
        loop {
            match self.serial_rx.try_recv() {
                Ok(Ok(packet)) => {
                    if let Some(s) = Self::parse_status_packet(&packet) {
                        self.state = s;
                        if self.input_mode == InputMode::Normal {
                            self.input = std::mem::take(&mut self.input).with_value(self.state.frequency_decihertz.to_string());
                        }
                        self.packet_counter += 1;
                    } else {
                        self.error_counter += 1;
                    }
                },
                Ok(Err(_)) => {
                    self.error_counter += 1;
                },
                Err(mpsc::TryRecvError::Empty) => break true,
                Err(mpsc::TryRecvError::Disconnected) => break false,
            }
        }
    }

    fn run(mut self, mut terminal: DefaultTerminal) -> Result<(JoinHandle<()>, JoinHandle<()>), Box<dyn Error>> {
        loop {
            if !self.handle_all_incoming_packets() {
                break;
            }
            terminal.draw(|frame| self.draw(frame))?;
            match event::poll(Duration::from_millis(50)) {
                Ok(true) => { 
                    let event = event::read()?;
                    if let Event::Key(key) = event {
                        match self.input_mode {
                            InputMode::Normal => {
                                if key.kind == KeyEventKind::Press {
                                    match key.code {
                                        KeyCode::Char('q') => break,
                                        KeyCode::Char('s') => { self.serial_tx.send(TxPacket::ToggleClock)?; },
                                        KeyCode::Char('t') => { self.serial_tx.send(TxPacket::ToggleClockEnable)?; },
                                        KeyCode::Char('j') => { self.serial_tx.send(TxPacket::ToggleJump)?; },
                                        KeyCode::Char('i') => { self.serial_tx.send(TxPacket::ToggleIncrement)?; },
                                        KeyCode::Char('c') => { self.serial_tx.send(TxPacket::ToggleClear)?; },
                                        KeyCode::Char('o') => { self.serial_tx.send(TxPacket::ToggleOutput)?; },
                                        KeyCode::Char('e') => { self.start_editing(); },
                                        _ => {},
                                    }
                                }
                            },
                            InputMode::Editing => match key.code {
                                KeyCode::Enter => {
                                    self.push_message();
                                    self.stop_editing();
                                },
                                _ => {
                                    self.input.handle_event(&event);
                                },
                            },
                        }
                    }
                },
                Ok(false) => {},
                Err(_) => todo!(),
            }
        }
        Ok((self.writer_thread, self.reader_thread))
    }

    fn start_editing(&mut self) {
        self.input_mode = InputMode::Editing
    }

    fn stop_editing(&mut self) {
        self.input_mode = InputMode::Normal
    }

    fn push_message(&mut self) {
        let val = self.input.value();
        match val.parse::<u32>() {
            Ok(val) => {
                if val <= 50000 {
                    self.serial_tx.send(TxPacket::ChangeFrequency(val)).unwrap();
                }
            }
            Err(_) => {},
        }
    }

    fn draw(&self, frame: &mut Frame) {
        let vertical = Layout::vertical([
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Fill(1),
        ]);
        let [
            top,
            signals,
            help
        ] = vertical.areas(frame.area());

        let top_areas = Layout::horizontal([
            Constraint::Fill(3),
            Constraint::Fill(3),
            Constraint::Fill(1),
            Constraint::Fill(1),
        ]);

        let [
            clock, frequency, packets, errors
        ] = top_areas.areas(top);

        let signals_areas = Layout::horizontal([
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
        ] = signals_areas.areas(signals);

        fn make_block_styled<'a>(name: &'a str, val: Span<'a>) -> Paragraph<'a> {
            let block = Block::new()
                .borders(Borders::ALL)
                .title(name);
            Paragraph::new(val)
                .block(block)
        }

        fn make_block(name: &str, val: String) -> Paragraph<'_> {
            let block = Block::new()
                .borders(Borders::ALL)
                .title(name);
            Paragraph::new(val)
                .block(block)
        }

        fn make_block_cond(name: &str, val: bool) -> Paragraph<'_> {
            let text = if val {
                Span::styled(
                    "ON",
                    Style::default()
                )
            } else {
                Span::styled(
                    "OFF",
                    Style::default().fg(Color::DarkGray)
                )
            };
            make_block_styled(name, text)
        }

        self.render_input(frame, frequency);
        frame.render_widget(make_block_cond("Clock", self.state.clock_running), clock);
        frame.render_widget(make_block("Errors", self.error_counter.to_string()), errors);
        frame.render_widget(make_block("Packets", self.packet_counter.to_string()), packets);

        frame.render_widget(make_block_cond("INC", self.state.increment), sig1);
        frame.render_widget(make_block_cond("JMP", self.state.jump), sig2);
        frame.render_widget(make_block_cond("CLR", self.state.clear), sig3);
        frame.render_widget(make_block_cond("OUT", self.state.output), sig4);

        let help_paragraph =
            Paragraph::new("(Q)uit | (S)tep | (T)oggle Clock | (J)ump | (I)ncrement | (C)lear | (O)utput | (E)dit clock period")
            .wrap(Wrap { trim: true });
        frame.render_widget(help_paragraph, help);
    }

    fn render_input(&self, frame: &mut Frame, area: Rect) {
        // keep 2 for borders and 1 for cursor
        let width = area.width.max(3) - 3;
        let scroll = self.input.visual_scroll(width as usize);
        let style = match self.input_mode {
            InputMode::Normal => Style::default(),
            InputMode::Editing => Color::Yellow.into(),
        };

        let input = Paragraph::new(self.input.value())
            .style(style)
            .scroll((0, scroll as u16))
            .block(Block::bordered().title("Clock Half-period (ms)"));
        frame.render_widget(input, area);

        if self.input_mode == InputMode::Editing {
            // Ratatui hides the cursor unless it's explicitly set. Position the  cursor past the
            // end of the input text and one line down from the border to the input line
            let x = self.input.visual_cursor().max(scroll) - scroll + 1;
            frame.set_cursor_position((area.x + x as u16, area.y + 1))
        }
    }
}

fn main() {
    let mut args = env::args().into_iter();
    _ = args.next();
    let serialport_device = args.next().expect("Specify serialport in arguments");
    let serialport = serialport::new(serialport_device, 115200)
        .open()
        .expect("Failed to open serial port");

    let app = App::new(serialport);
    let terminal = ratatui::init();
    let (t1, t2) = app.run(terminal).unwrap();
    ratatui::restore();
    _ = t1.join();
    _ = t2.join();
}
