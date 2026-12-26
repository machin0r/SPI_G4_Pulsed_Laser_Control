//! Laser control library for SPI G4 pulsed lasers.
//!
//! This library provides high-level control over pulsed lasers via serial communication.
//! It handles command formatting, error checking, and state management.

use serialport::{Parity, SerialPort, StopBits};
use std::io::Write;
use std::time::Duration;

/// Errors returned when talking to the laser.
#[derive(Debug)]
pub enum LaserError {
    /// The serial connection has not been established.
    NotConnected,
    /// Reading from or writing to the serial port failed.
    Io(std::io::Error),
    /// The laser replied with an error code.
    Laser { code: String, message: String },
    /// The laser's reply could not be parsed.
    Parse(String),
    /// The status word bit cannot be written.
    BitNotWritable(u8),
}

impl std::fmt::Display for LaserError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotConnected => write!(f, "Serial connection not established"),
            Self::Io(e) => write!(f, "Serial I/O error: {}", e),
            Self::Laser { code, message } => write!(f, "{}: {}", code, message),
            Self::Parse(message) => write!(f, "{}", message),
            Self::BitNotWritable(bit) => write!(f, "Bit {} is not writable", bit),
        }
    }
}

impl std::error::Error for LaserError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for LaserError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// Low-level serial communication handler for pulsed lasers.
///
/// Manages the serial port connection and handles sending/receiving
/// commands with proper formatting and error checking.
pub struct PulsedLaserSerial {
    port: String,
    baud_rate: u32,
    stop_bits: StopBits,
    parity: Parity,
    timeout: Duration,
    connection: Option<Box<dyn SerialPort>>,
}

/// High-level interface for controlling a pulsed laser.
///
/// Maintains the current state of the laser and provides
/// methods for setting and querying laser parameters.
pub struct PulsedLaser {
    control_mode: i8,
    simmer_current: i32,
    active_current: i32,
    waveform: i8,
    prf_hz: i32,
    pulse_burst_length: i32,
    pump_duty: i32,

    alarms: Vec<String>,

    // Monitoring Word Vars
    monitor: bool,
    alarm_state_monitor: bool,
    laser_temp_monitor: bool,
    beam_delivery_temp_monitor: bool,
    system_fault_monitor: bool,
    deactivated_monitor: bool,
    emission_warning_monitor: bool,
    laser_on_monitor: bool,

    laser_temp: f32,
    beam_delivery_temp: f32,
    diode_currents: Vec<f32>,
    operating_hours: i32,
    external_prf: i32,
    extended_diode_currents: Vec<f32>,
    status_word_int: u16,

    serial_number: u32,
    part_number: String,
    vendor_info: String,

    // Status Word Vars
    external_pulse_trigger: bool,
    pilot_laser: bool,
    external_current_control: bool,
    mode: bool,
    pulses: bool,
    enable: bool,

    serial_conn: Option<PulsedLaserSerial>,
}

impl PulsedLaserSerial {
    /// Creates a new serial connection configuration.
    ///
    /// Note: This does not open the connection. Call [`open_connection`]
    /// to establish the connection.
    ///
    /// [`open_connection`]: PulsedLaserSerial::open_connection
    pub fn new(
        port: String,
        baud_rate: u32,
        stop_bits: StopBits,
        parity: Parity,
        timeout: Duration,
    ) -> Self {
        Self {
            port,
            baud_rate,
            stop_bits,
            parity,
            timeout,
            connection: None,
        }
    }

    fn error_check(&self, error_code: &str) -> String {
        match error_code {
            "E5" => "Illegal character",
            "E6" => "Too few characters",
            "E7" => "Illegal password character",
            "E8" => "Incorrect password",
            "E9" => "Insufficient privilege",
            "E10" => "Syntax error: command not recognised",
            "E11" => "'Set' method not available for this command",
            "E12" => "'Get' method not available for this command",
            "E13" => "Parameter error: too many characters",
            "E14" => "Parameter error: not a number",
            "E15" => "Unsupported command in this laser",
            "E16" => "Command not available (e.g. password protected)",
            "E17" => "Too few parameters",
            "E18" => "Too many parameters",
            "E20" => "Parameter out of range",
            "E21" => "Command not executed because an alarm is active",
            "E22" => "Command not executed because of beam delivery alarm(1)",
            "E23" => "Command not executed because of temperature alarm",
            "E24" => "Command not executed because power supplies were not ready",
            "E25" => "Command not executed because Laser is not ready",
            "E26" => "Command not executed because it is not available in the active Laser Mode",
            "E27" => "Command not executed because Laser_Enable input signal is active (high)",
            "E28" => "Command not executed - bit is already set",
            "E29" => "Command not executed - bit is already set",
            "E30" => "Command could not be executed because Laser is enabled",
            "E31" => "Command could not be executed because Laser is not enabled",
            "E32" => "Command could not be executed - parameter under hardware control",
            "E33" => "Command could not be executed - parameter under software control",
            "E34" => "Command could not be executed because pilot Laser is enabled",
            "E35" => "Command could not be executed because pulse repetition rate is out of range",
            _ => "Unknown error code",
        }
        .to_string()
    }

    fn open_connection(&mut self) -> Result<(), serialport::Error> {
        let port = serialport::new(&self.port, self.baud_rate)
            .timeout(self.timeout)
            .stop_bits(self.stop_bits)
            .parity(self.parity)
            .open()?;
        self.connection = Some(port);
        Ok(())
    }

    pub fn close_connection(&mut self) {
        self.connection = None;
    }

    fn write(&mut self, data: &[u8]) -> Result<(), std::io::Error> {
        match &mut self.connection {
            Some(port) => port.write_all(data),
            None => Err(std::io::Error::new(
                std::io::ErrorKind::NotConnected,
                "Port not open",
            )),
        }
    }

    fn read(&mut self, buf: &mut [u8]) -> Result<usize, std::io::Error> {
        match &mut self.connection {
            Some(port) => port.read(buf),
            None => Err(std::io::Error::new(
                std::io::ErrorKind::NotConnected,
                "Port not open",
            )),
        }
    }

    /// Reads one line, or returns `None` if the laser sends nothing before the timeout.
    fn read_reply(&mut self) -> Result<Option<String>, std::io::Error> {
        let mut buffer = Vec::new();
        let mut byte = [0u8; 1];
        let mut received = false;
        loop {
            match self.read(&mut byte) {
                Ok(_) => received = true,
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut && !received => return Ok(None),
                Err(e) => return Err(e),
            }

            if byte[0] == b'\n' {
                break;
            }
            if byte[0] != b'\r' {
                buffer.push(byte[0]);
            }
        }
        String::from_utf8(buffer)
            .map(Some)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    /// Sends a command to the laser and returns the response.
    ///
    /// # Arguments
    ///
    /// * `command` - The command string (without CR/LF terminators)
    ///
    /// # Returns
    ///
    /// * `Ok(String)` - The laser's response
    /// * `Err(LaserError)` - Error from the laser or the serial port
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - Serial port is not open
    /// - Write/read operation fails
    /// - Laser returns an error code (E5-E35)
    pub fn send_command(&mut self, command: String) -> Result<String, LaserError> {
        self.transact(command)?.ok_or_else(|| {
            LaserError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "No reply from laser",
            ))
        })
    }

    /// Sends a command whose reply is several lines. Lines are read until
    /// the laser stops sending, so this waits for the timeout.
    fn send_multiline_command(&mut self, command: String) -> Result<String, LaserError> {
        let mut reply = self.send_command(command)?;
        while let Some(line) = self.read_reply()? {
            reply.push('\n');
            reply.push_str(&line);
        }
        Ok(reply)
    }

    /// Sends a "set" command. The laser only replies if the command fails,
    /// so silence until the timeout means success.
    fn send_set_command(&mut self, command: String) -> Result<(), LaserError> {
        self.transact(command)?;
        Ok(())
    }

    /// Sends a command and returns the reply, if there is one.
    fn transact(&mut self, command: String) -> Result<Option<String>, LaserError> {
        if self.connection.is_none() {
            return Err(LaserError::NotConnected);
        }

        // Drop anything left over, such as a reply that arrived too late
        if let Some(port) = &self.connection {
            port.clear(serialport::ClearBuffer::Input)
                .map_err(std::io::Error::from)?;
        }

        let command = format!("{}\r\n", command);
        self.write(command.as_bytes())?;

        match self.read_reply()? {
            Some(reply) if reply.starts_with('E') => Err(LaserError::Laser {
                message: self.error_check(&reply),
                code: reply,
            }),
            reply => Ok(reply),
        }
    }
}

impl PulsedLaser {
    pub fn new() -> Self {
        Self {
            control_mode: 0,
            simmer_current: 0,
            active_current: 0,
            waveform: 0,
            prf_hz: 0,
            pulse_burst_length: 0,
            pump_duty: 0,
            alarms: Vec::new(),
            monitor: false,
            alarm_state_monitor: false,
            laser_temp_monitor: false,
            beam_delivery_temp_monitor: false,
            system_fault_monitor: false,
            deactivated_monitor: false,
            emission_warning_monitor: false,
            laser_on_monitor: false,
            laser_temp: 0.0,
            beam_delivery_temp: 0.0,
            diode_currents: Vec::new(),
            operating_hours: 0,
            external_prf: 0,
            extended_diode_currents: Vec::new(),
            status_word_int: 0,
            serial_number: 0,
            part_number: String::new(),
            vendor_info: String::new(),
            external_pulse_trigger: false,
            pilot_laser: false,
            external_current_control: false,
            mode: false,
            pulses: false,
            enable: false,
            serial_conn: None,
        }
    }

    /// Last value read for control mode.
    pub fn control_mode(&self) -> i8 {
        self.control_mode
    }

    /// Last value read for simmer current.
    pub fn simmer_current(&self) -> i32 {
        self.simmer_current
    }

    /// Last value read for active current.
    pub fn active_current(&self) -> i32 {
        self.active_current
    }

    /// Last value read for waveform.
    pub fn waveform(&self) -> i8 {
        self.waveform
    }

    /// Last value read for prf hz.
    pub fn prf_hz(&self) -> i32 {
        self.prf_hz
    }

    /// Last value read for pulse burst length.
    pub fn pulse_burst_length(&self) -> i32 {
        self.pulse_burst_length
    }

    /// Last value read for pump duty.
    pub fn pump_duty(&self) -> i32 {
        self.pump_duty
    }

    /// Last value read for alarms.
    pub fn alarms(&self) -> &[String] {
        &self.alarms
    }

    /// Last value read for monitor.
    pub fn monitor(&self) -> bool {
        self.monitor
    }

    /// Last value read for alarm state monitor.
    pub fn alarm_state_monitor(&self) -> bool {
        self.alarm_state_monitor
    }

    /// Last value read for laser temp monitor.
    pub fn laser_temp_monitor(&self) -> bool {
        self.laser_temp_monitor
    }

    /// Last value read for beam delivery temp monitor.
    pub fn beam_delivery_temp_monitor(&self) -> bool {
        self.beam_delivery_temp_monitor
    }

    /// Last value read for system fault monitor.
    pub fn system_fault_monitor(&self) -> bool {
        self.system_fault_monitor
    }

    /// Last value read for deactivated monitor.
    pub fn deactivated_monitor(&self) -> bool {
        self.deactivated_monitor
    }

    /// Last value read for emission warning monitor.
    pub fn emission_warning_monitor(&self) -> bool {
        self.emission_warning_monitor
    }

    /// Last value read for laser on monitor.
    pub fn laser_on_monitor(&self) -> bool {
        self.laser_on_monitor
    }

    /// Last value read for laser temp.
    pub fn laser_temp(&self) -> f32 {
        self.laser_temp
    }

    /// Last value read for beam delivery temp.
    pub fn beam_delivery_temp(&self) -> f32 {
        self.beam_delivery_temp
    }

    /// Last value read for diode currents.
    pub fn diode_currents(&self) -> &[f32] {
        &self.diode_currents
    }

    /// Last value read for operating hours.
    pub fn operating_hours(&self) -> i32 {
        self.operating_hours
    }

    /// Last value read for external prf.
    pub fn external_prf(&self) -> i32 {
        self.external_prf
    }

    /// Last value read for extended diode currents.
    pub fn extended_diode_currents(&self) -> &[f32] {
        &self.extended_diode_currents
    }

    /// Last value read for status word int.
    pub fn status_word_int(&self) -> u16 {
        self.status_word_int
    }

    /// Last value read for serial number.
    pub fn serial_number(&self) -> u32 {
        self.serial_number
    }

    /// Last value read for part number.
    pub fn part_number(&self) -> &str {
        &self.part_number
    }

    /// Last value read for vendor info.
    pub fn vendor_info(&self) -> &str {
        &self.vendor_info
    }

    /// Last value read for external pulse trigger.
    pub fn external_pulse_trigger(&self) -> bool {
        self.external_pulse_trigger
    }

    /// Last value read for pilot laser.
    pub fn pilot_laser(&self) -> bool {
        self.pilot_laser
    }

    /// Last value read for external current control.
    pub fn external_current_control(&self) -> bool {
        self.external_current_control
    }

    /// Last value read for mode.
    pub fn mode(&self) -> bool {
        self.mode
    }

    /// Last value read for pulses.
    pub fn pulses(&self) -> bool {
        self.pulses
    }

    /// Last value read for enable.
    pub fn enable(&self) -> bool {
        self.enable
    }

    fn decode_alarms(&self, alarm_code: i32) -> String {
        match alarm_code {
            40..=49 => "System fault: diode driver current".to_string(),
            50..=53 => "System fault: seed laser".to_string(),
            65 => "System fault: beam delivery temperature sensor fault (1)".to_string(),
            66 => "Beam delivery temperature alarm (1)".to_string(),
            80 => "Base plate temperature alarm".to_string(),
            82 => "System fault: base plate temperature sensor fault".to_string(),
            93 => "Power supply alarm. When supply is restored the Laser returns to the STANDBY state".to_string(),
            95 => "Fan alarm. The Laser continues to operate if one fan stalls. The fan noise increases as the  remaining 3 fans increase their speed to compensate. Only cleared by cycling the power supply.".to_string(),
            99 => "Emergency stop alarm Triggered by the Laser_Disable signal".to_string(),
            100.. => "System fault: internal laser fault".to_string(),
            _ => format!("Unknown alarm: {}", alarm_code),
        }
    }

    pub fn create_serial_connection(
        &mut self,
        port: String,
        baud_rate: u32,
        stop_bits: StopBits,
        parity: Parity,
        timeout: Duration,
    ) -> Result<(), serialport::Error> {
        let mut serial = PulsedLaserSerial::new(port, baud_rate, stop_bits, parity, timeout);
        serial.open_connection()?;
        self.serial_conn = Some(serial);
        Ok(())
    }

    pub fn close_serial(&mut self) {
        self.serial_conn = None;
    }

    /// Sets the current control mode of the laser.
    ///
    /// Sets the passed control mode on the laser and updates
    /// the internal state. Modes are 0-7
    ///
    /// # Returns
    ///
    /// # Arguments
    /// * `mode` - The mode to put the laser in
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the set command fails.
    pub fn set_control_mode(&mut self, mode: i8) -> Result<(), LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let set_command = format!("SM {}", mode);
        serial.send_set_command(set_command)?;

        self.control_mode = mode;
        Ok(())
    }

    /// Gets the current control mode from the laser.
    ///
    /// Queries the laser for its current control mode and updates
    /// the internal state.
    ///
    /// # Returns
    ///
    /// The current control mode (0-255)
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn get_control_mode(&mut self) -> Result<i8, LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let result = serial.send_command("GM".to_string())?;

        let mode = result
            .trim()
            .parse::<i8>()
            .map_err(|e| LaserError::Parse(format!("Failed to parse mode: {}", e)))?;

        self.control_mode = mode;
        Ok(mode)
    }

    /// Sets a bit in the laser's status word.
    ///
    /// Only bits 0, 1, 3, 4, 8, 9 are writable.
    ///
    /// Updates the internal state.
    ///
    ///
    /// # Returns
    ///
    /// # Arguments
    /// * `bit` - The bit to set
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the set command fails.
    pub fn set_status_word(&mut self, bit: u8) -> Result<(), LaserError> {
        if ![0, 1, 3, 4, 8, 9].contains(&bit) {
            return Err(LaserError::BitNotWritable(bit));
        }

        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let set_command = format!("SS {}", bit);
        serial.send_set_command(set_command)?;

        match bit {
            0 => self.enable = true,
            1 => self.pulses = true,
            3 => self.mode = true,
            4 => self.external_current_control = true,
            8 => self.pilot_laser = true,
            9 => self.external_pulse_trigger = true,
            _ => unreachable!(),
        }
        Ok(())
    }

    /// Clears a bit in the laser's status word.
    ///
    /// Only bits 0, 1, 3, 4, 8, 9 are writable.
    ///
    /// Updates the internal state.
    ///
    /// # Returns
    ///
    /// # Arguments
    /// * `bit` - The bit to cleat
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the set command fails.
    pub fn clear_status_word(&mut self, bit: u8) -> Result<(), LaserError> {
        if ![0, 1, 3, 4, 8, 9].contains(&bit) {
            return Err(LaserError::BitNotWritable(bit));
        }

        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let set_command = format!("SC {}", bit);
        serial.send_set_command(set_command)?;

        match bit {
            0 => self.enable = false,
            1 => self.pulses = false,
            3 => self.mode = false,
            4 => self.external_current_control = false,
            8 => self.pilot_laser = false,
            9 => self.external_pulse_trigger = false,
            _ => unreachable!(),
        }
        Ok(())
    }

    fn parse_bit(&self, result: &str, position: usize) -> Result<bool, LaserError> {
        result
            .chars()
            .nth(position)
            .ok_or_else(|| {
                LaserError::Parse(format!(
                    "Invalid status word format at position {}",
                    position
                ))
            })?
            .to_digit(10)
            .ok_or_else(|| LaserError::Parse(format!("Invalid digit at position {}", position)))
            .map(|digit| digit == 1)
    }

    /// Get the value of the laser's status word.
    ///
    /// Updates the internal state with the different bit meanings
    ///
    /// # Returns
    /// The status bit as a string
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the get command fails.
    pub fn get_status_word(&mut self) -> Result<String, LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let result = serial.send_command("GS".to_string())?;

        self.enable = self.parse_bit(&result, 0)?;
        self.pulses = self.parse_bit(&result, 3)?;
        self.mode = self.parse_bit(&result, 6)?;
        self.external_current_control = self.parse_bit(&result, 9)?;
        self.pilot_laser = self.parse_bit(&result, 12)?;
        self.external_pulse_trigger = self.parse_bit(&result, 15)?;

        Ok(result)
    }

    /// Set the current control mode on the laser.
    ///
    /// The current is limited from 0-100.
    ///
    /// # Returns
    ///
    /// # Arguments
    /// * `current` - The simmer current value to set in A
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn set_simmer_current(&mut self, current: i32) -> Result<(), LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let set_command = format!("SH {}", current);
        serial.send_set_command(set_command)?;

        self.simmer_current = current;

        Ok(())
    }

    /// Gets the simmer current from the laser.
    ///
    /// The current is limited from 0-100.
    ///
    /// # Returns
    ///
    /// The simmer current value.
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the set command fails.
    pub fn get_simmer_current(&mut self) -> Result<i32, LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let result = serial.send_command("GH".to_string())?;

        let current = result
            .trim()
            .parse::<i32>()
            .map_err(|e| LaserError::Parse(format!("Failed to parse simmer current: {}", e)))?;

        self.simmer_current = current;
        Ok(current)
    }

    /// Set the active current for the laser.
    ///
    /// The current is limited from 0-1000.
    /// Active current is proportional to power
    ///
    /// # Returns
    ///
    /// # Arguments
    /// * `current` - The active current value to set
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn set_active_current(&mut self, current: i32) -> Result<(), LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let set_command = format!("SI {}", current);
        serial.send_set_command(set_command)?;

        self.active_current = current;

        Ok(())
    }

    /// Gets the active current from the laser.
    ///
    /// The current is limited from 0-1000.
    /// Active current is proportional to power
    ///
    /// # Returns
    ///
    /// The active current value.
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the set command fails.
    pub fn get_active_current(&mut self) -> Result<i32, LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let result = serial.send_command("GI".to_string())?;

        let current = result
            .trim()
            .parse::<i32>()
            .map_err(|e| LaserError::Parse(format!("Failed to parse active current: {}", e)))?;

        self.active_current = current;
        Ok(current)
    }

    /// Sets the pulse waveform to use.
    ///
    /// Waveforms available are 0-31
    ///
    /// # Returns
    ///
    /// # Arguments
    /// * `waveform` - The pulsed waveform
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn set_waveform(&mut self, waveform: i8) -> Result<(), LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let set_command = format!("SW {}", waveform);
        serial.send_set_command(set_command)?;

        self.waveform = waveform;

        Ok(())
    }

    /// Gets the active pulse waveform from the laser.
    ///
    /// Waveforms are 0-31
    ///
    /// # Returns
    ///
    /// The active pulse waveform.
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the set command fails.
    pub fn get_waveform(&mut self) -> Result<i8, LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let result = serial.send_command("GW".to_string())?;

        let waveform = result
            .trim()
            .parse::<i8>()
            .map_err(|e| LaserError::Parse(format!("Failed to parse waveform: {}", e)))?;

        self.waveform = waveform;
        Ok(waveform)
    }

    /// Set the Pulse Repetition Frequency (PRF) of the laser.
    ///
    /// The PRF is limited from 1000-1000000 in pulsed mode,
    /// and 100 to 100000 in modulated CW mode.
    ///
    /// Change is implemented when pulses start ('SS 1' sent)
    /// Every time a change is made, 'SS 1' still needs to be sent to update
    ///
    /// # Returns
    ///
    /// # Arguments
    /// * `prf_hz` - The Pulse Repetition Frequency to set
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn set_prf(&mut self, prf_hz: i32) -> Result<(), LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let set_command = format!("SR {}", prf_hz);
        serial.send_set_command(set_command)?;

        self.prf_hz = prf_hz;

        Ok(())
    }

    /// Get the Pulse Repetition Frequency (PRF) from the laser.
    ///
    /// The PRF is limited from 1000-1000000 in pulsed mode,
    /// and 100 to 100000 in modulated CW mode.
    ///
    /// # Returns
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn get_prf(&mut self) -> Result<i32, LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let result = serial.send_command("GR".to_string())?;

        let prf = result
            .trim()
            .parse::<i32>()
            .map_err(|e| LaserError::Parse(format!("Failed to parse PRF: {}", e)))?;

        self.prf_hz = prf;
        Ok(prf)
    }

    /// Set the pulse burst length of the laser.
    ///
    /// This is the number of pulses produced
    /// when the Laser_Emission_Gate input = High
    /// The pulse burst length can be 0000000-10000000
    /// =0 is continuous pulsing
    ///
    /// Change is implemented when pulses start ('SS 1' sent)
    /// Every time a change is made, 'SS 1' still needs to be sent to update
    ///
    /// # Returns
    ///
    /// # Arguments
    /// * `pulse_burst` - The pulse burst length to use
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn set_pulse_burst_length(&mut self, pulse_burst: i32) -> Result<(), LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let set_command = format!("SL {}", pulse_burst);
        serial.send_set_command(set_command)?;

        self.pulse_burst_length = pulse_burst;

        Ok(())
    }

    /// Get the pulse burst length from the laser.
    ///
    /// This is the number of pulses produced
    /// when the Laser_Emission_Gate input = High
    /// The pulse burst length can be 0000000-10000000
    /// =0 is continuous pulsing
    ///
    /// # Returns
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn get_pulse_burst_length(&mut self) -> Result<i32, LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let result = serial.send_command("GL".to_string())?;

        let pulse_burst_length = result
            .trim()
            .parse::<i32>()
            .map_err(|e| LaserError::Parse(format!("Failed to parse pulse burst length: {}", e)))?;

        self.pulse_burst_length = pulse_burst_length;
        Ok(pulse_burst_length)
    }

    /// Set the pump modulation duty factor when laser in CWM mode
    ///
    /// Pump duty can be 0000-1000
    ///
    /// Change is implemented when pulses start ('SS 1' sent)
    /// Every time a change is made, 'SS 1' still needs to be sent to update
    ///
    /// # Returns
    ///
    /// # Arguments
    /// * `pump_duty` - The pump modulation duy factor
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn set_pump_duty(&mut self, pump_duty: i32) -> Result<(), LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let set_command = format!("SF {}", pump_duty);
        serial.send_set_command(set_command)?;

        self.pump_duty = pump_duty;

        Ok(())
    }

    /// Get the pump modulation duty factor when laser in CWM mode
    ///
    /// Pump duty can be 0000-1000
    ///
    /// # Returns
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn get_pump_duty(&mut self) -> Result<i32, LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let result = serial.send_command("GF".to_string())?;

        let pump_duty = result
            .trim()
            .parse::<i32>()
            .map_err(|e| LaserError::Parse(format!("Failed to parse pump duty: {}", e)))?;

        self.pump_duty = pump_duty;
        Ok(pump_duty)
    }

    /// Query the alarms active
    ///
    /// Each alarm is passed to decode_alarms, and the returned error message
    /// is appended to the alarms array
    ///
    /// # Returns
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn query_alarms(&mut self) -> Result<(), LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let result = match serial.transact("QA".to_string())? {
            Some(alarms) => alarms,
            None => {
                // No reply means no alarms, but a disconnected laser is also
                // silent, so check the link with a command that always replies
                serial.send_command("QS".to_string())?;
                String::new()
            }
        };

        let new_alarms: Vec<String> = result
            .split(", ")
            .filter(|s| !s.is_empty()) // Handles trailing commas
            .map(|s| {
                s.parse::<i32>()
                    .map(|code| self.decode_alarms(code))
                    .map_err(|e| LaserError::Parse(format!("Failed to parse alarm '{}': {}", s, e)))
            })
            .collect::<Result<Vec<_>, _>>()?;

        self.alarms = new_alarms;

        Ok(())
    }

    /// Query the monitoring signals
    ///
    /// Response is a status byte
    ///
    /// # Returns
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn query_monitoring_states(&mut self) -> Result<(), LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let result = serial.send_command("QD".to_string())?;

        self.monitor = self.parse_bit(&result, 0)?;
        self.alarm_state_monitor = self.parse_bit(&result, 1)?;
        self.laser_temp_monitor = self.parse_bit(&result, 2)?;
        self.beam_delivery_temp_monitor = self.parse_bit(&result, 3)?;
        self.system_fault_monitor = self.parse_bit(&result, 4)?;
        self.deactivated_monitor = self.parse_bit(&result, 5)?;
        self.emission_warning_monitor = self.parse_bit(&result, 6)?;
        self.laser_on_monitor = self.parse_bit(&result, 7)?;

        Ok(())
    }

    /// Query the laser temperature
    ///
    /// Response is "nn.n" from 00.0-85.0 C
    ///
    /// # Returns
    ///
    /// The current laser temperature
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn query_laser_temp(&mut self) -> Result<f32, LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let result = serial.send_command("QT".to_string())?;

        let laser_temp = result
            .trim()
            .parse::<f32>()
            .map_err(|e| LaserError::Parse(format!("Failed to parse laser temperature: {}", e)))?;

        self.laser_temp = laser_temp;
        Ok(laser_temp)
    }

    /// Query the beam delivery temperature
    ///
    /// Response is "nn.n" from 00.0-85.0 C
    ///
    /// # Returns
    ///
    /// The current beam delivery temperature
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn query_beam_delivery_temp(&mut self) -> Result<f32, LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let result = serial.send_command("QU".to_string())?;

        let beam_delivery_temp = result.trim().parse::<f32>().map_err(|e| {
            LaserError::Parse(format!("Failed to parse beam delivery temperature: {}", e))
        })?;

        self.beam_delivery_temp = beam_delivery_temp;
        Ok(beam_delivery_temp)
    }

    /// Query the diode currents of the pump laser driven stages
    ///
    /// Response is 0-20000 mA, there are two values returned.
    ///
    /// # Returns
    ///
    /// The active diode currents
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn query_active_diode_currents(&mut self) -> Result<Vec<f32>, LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let result = serial.send_command("QI".to_string())?;

        let diode_currents = result
            .split(", ")
            .map(|s| s.trim().parse::<f32>())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| {
                LaserError::Parse(format!("Failed to parse the active diode current: {}", e))
            })?;

        self.diode_currents = diode_currents.clone();
        Ok(diode_currents)
    }

    /// Query the operating time of the laser
    ///
    /// Time for which the 24V Logic supply has been applied
    ///
    /// # Returns
    ///
    /// The time the laser has been operating for
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn query_operating_hours(&mut self) -> Result<i32, LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let result = serial.send_command("QH".to_string())?;

        let operating_hours = result
            .trim()
            .parse::<i32>()
            .map_err(|e| LaserError::Parse(format!("Failed to parse operating hours: {}", e)))?;

        self.operating_hours = operating_hours;
        Ok(operating_hours)
    }

    /// Query the external Pulse Repetition Frequency of the laser
    ///
    /// Returns the measured repetition rate in Hz of the external
    /// pulse trigger signal (rising edge to rising edge
    ///
    /// 0-1000000 Hz
    ///
    /// # Returns
    ///
    /// The externally applied PRF
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn query_ext_prf(&mut self) -> Result<i32, LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let result = serial.send_command("QR".to_string())?;

        let external_prf = result
            .trim()
            .parse::<i32>()
            .map_err(|e| LaserError::Parse(format!("Failed to parse external PRF: {}", e)))?;

        self.external_prf = external_prf;
        Ok(external_prf)
    }

    /// Query the extended diode currents of the pump laser driven stages in high power lasers
    ///
    /// Response is 0-20000 mA, there are three or four  values returned.
    ///
    /// # Returns
    ///
    /// The extended diode currents
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn query_extended_diode_currents(&mut self) -> Result<Vec<f32>, LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let result = serial.send_command("QJ".to_string())?;

        let extended_diode_current = result
            .split(", ")
            .map(|s| s.trim().parse::<f32>())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| {
                LaserError::Parse(format!("Failed to parse the extended diode current: {}", e))
            })?;

        self.extended_diode_currents = extended_diode_current.clone();
        Ok(extended_diode_current)
    }

    /// Query the status word as an unsigned 16-bit integer
    ///
    /// # Returns
    ///
    /// The status word
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn query_status_word_int(&mut self) -> Result<u16, LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let result = serial.send_command("QS".to_string())?;

        let status_word_int = result
            .trim()
            .parse::<u16>()
            .map_err(|e| LaserError::Parse(format!("Failed to parse status word: {}", e)))?;

        self.status_word_int = status_word_int;
        Ok(status_word_int)
    }

    /// Query the laser serial number
    ///
    /// # Returns
    ///
    /// The serial number
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn read_serial_number(&mut self) -> Result<u32, LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let result = serial.send_command("RSN".to_string())?;

        let serial_number = result
            .trim()
            .parse::<u32>()
            .map_err(|e| LaserError::Parse(format!("Failed to parse serial number: {}", e)))?;

        self.serial_number = serial_number;
        Ok(serial_number)
    }

    /// Query the laser part number
    ///
    /// # Returns
    ///
    /// The part number
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn read_part_number(&mut self) -> Result<String, LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let part_number = serial.send_command("RPN".to_string())?;

        self.part_number = part_number.clone();
        Ok(part_number)
    }

    /// Query the vendor information
    ///
    /// # Returns
    ///
    /// The vendor information in the form:
    /// FPGA HW Rev: 8.x.x
    /// NIOS-II FW Rev: 8.x.x
    /// Stellaris FW Rev: 0.0.x.x
    /// IP Config: xxx.xxx.xxx.xxx DHCP
    /// Driver FW Rev: x.x
    ///
    /// # Errors
    ///
    /// Returns an error if the serial connection is not established
    /// or if the laser's response cannot be parsed.
    pub fn query_vendor_info(&mut self) -> Result<String, LaserError> {
        let serial = self.serial_conn.as_mut().ok_or(LaserError::NotConnected)?;

        let vendor_info = serial.send_multiline_command("QV".to_string())?;

        self.vendor_info = vendor_info.clone();
        Ok(vendor_info)
    }

    pub fn initialise_laser(&mut self) -> Result<(), LaserError> {
        self.get_control_mode()?;
        self.get_status_word()?;
        self.get_simmer_current()?;
        self.get_active_current()?;
        self.get_waveform()?;
        self.get_prf()?;
        self.get_pulse_burst_length()?;
        self.get_pump_duty()?;
        self.query_monitoring_states()?;
        self.query_laser_temp()?;
        self.query_beam_delivery_temp()?;
        self.query_active_diode_currents()?;
        self.query_operating_hours()?;
        self.query_ext_prf()?;
        self.query_extended_diode_currents()?;
        self.query_status_word_int()?;
        self.read_serial_number()?;
        self.read_part_number()?;
        self.query_vendor_info()?;
        self.query_alarms()?;

        Ok(())
    }
}

impl Default for PulsedLaser {
    fn default() -> Self {
        Self::new()
    }
}

// The tests talk to a pseudo-terminal pair, which only exists on Unix.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serialport::TTYPort;

    /// Returns a laser and the far end of its port.
    fn connected_laser() -> (PulsedLaser, TTYPort) {
        let (mut far_end, port) = TTYPort::pair().unwrap();
        far_end.set_timeout(Duration::from_secs(5)).unwrap();

        let mut serial = PulsedLaserSerial::new(
            String::new(),
            115200,
            StopBits::One,
            Parity::None,
            Duration::from_secs(1),
        );
        serial.connection = Some(Box::new(port));

        let mut laser = PulsedLaser::new();
        laser.serial_conn = Some(serial);
        (laser, far_end)
    }

    /// Returns a laser which answers its first command with `reply`.
    fn laser_with_reply(reply: &'static str) -> (PulsedLaser, std::thread::JoinHandle<TTYPort>) {
        let (laser, mut far_end) = connected_laser();

        let handle = std::thread::spawn(move || {
            let mut byte = [0u8; 1];
            while byte[0] != b'\n' {
                std::io::Read::read_exact(&mut far_end, &mut byte).unwrap();
            }
            far_end.write_all(reply.as_bytes()).unwrap();
            far_end
        });
        (laser, handle)
    }

    #[test]
    fn set_command_with_no_reply_succeeds() {
        let (mut laser, _far_end) = laser_with_reply("");

        laser.set_prf(50000).unwrap();

        assert_eq!(laser.prf_hz(), 50000);
    }

    #[test]
    fn set_command_reports_laser_errors() {
        let (mut laser, _far_end) = laser_with_reply("E20\r\n");

        assert!(matches!(laser.set_prf(1), Err(LaserError::Laser { .. })));
    }

    /// Returns a laser whose far end answers each expected command in turn.
    /// An empty reply means the far end stays silent.
    fn laser_with_script(
        script: &'static [(&str, &str)],
    ) -> (PulsedLaser, std::thread::JoinHandle<TTYPort>) {
        let (laser, mut far_end) = connected_laser();

        let handle = std::thread::spawn(move || {
            for (command, reply) in script {
                let mut received = vec![0; command.len() + 2];
                std::io::Read::read_exact(&mut far_end, &mut received).unwrap();
                assert_eq!(received, format!("{}\r\n", command).as_bytes());
                far_end.write_all(reply.as_bytes()).unwrap();
            }
            far_end
        });
        (laser, handle)
    }

    #[test]
    fn silent_alarm_query_means_no_alarms() {
        let (mut laser, far_end) = laser_with_script(&[("QA", ""), ("QS", "2144\r\n")]);

        laser.query_alarms().unwrap();

        assert!(laser.alarms().is_empty());
        far_end.join().unwrap();
    }

    #[test]
    fn silent_alarm_query_from_disconnected_laser_is_an_error() {
        let (mut laser, _far_end) = laser_with_reply("");

        assert!(matches!(laser.query_alarms(), Err(LaserError::Io(_))));
    }

    #[test]
    fn vendor_info_is_queried_with_qv() {
        let (mut laser, far_end) = laser_with_script(&[("QV", "FPGA HW Rev: 8.0.0\r\n")]);

        assert_eq!(laser.query_vendor_info().unwrap(), "FPGA HW Rev: 8.0.0");
        far_end.join().unwrap();
    }

    #[test]
    fn vendor_info_includes_every_line() {
        let (mut laser, _far_end) =
            laser_with_reply("FPGA HW Rev: 8.0.0\r\nNIOS-II FW Rev: 8.0.0\r\n");

        assert_eq!(
            laser.query_vendor_info().unwrap(),
            "FPGA HW Rev: 8.0.0\nNIOS-II FW Rev: 8.0.0"
        );
    }

    #[test]
    fn garbled_alarm_reply_keeps_previous_alarms() {
        let (mut laser, far_end) = laser_with_script(&[("QA", "80\r\n"), ("QA", "8?\r\n")]);
        laser.query_alarms().unwrap();

        assert!(matches!(laser.query_alarms(), Err(LaserError::Parse(_))));
        assert_eq!(laser.alarms(), ["Base plate temperature alarm"]);
        far_end.join().unwrap();
    }

    #[test]
    fn stale_input_is_discarded_before_a_command() {
        let (mut laser, mut far_end) = connected_laser();
        far_end.write_all(b"E20\r\n").unwrap(); // a late reply to an earlier command

        laser.set_prf(50000).unwrap();
    }

    #[test]
    fn queried_values_can_be_read_back() {
        let (mut laser, _far_end) = laser_with_reply("66, 80\r\n");

        laser.query_alarms().unwrap();

        assert_eq!(
            laser.alarms(),
            [
                "Beam delivery temperature alarm (1)",
                "Base plate temperature alarm"
            ]
        );
    }

    #[test]
    fn laser_error_codes_are_reported() {
        let (mut laser, _far_end) = laser_with_reply("E9\r\n");

        match laser.get_prf() {
            Err(LaserError::Laser { code, message }) => {
                assert_eq!(code, "E9");
                assert_eq!(message, "Insufficient privilege");
            }
            other => panic!("expected a laser error, got {:?}", other),
        }
    }

    #[test]
    fn unconnected_laser_is_reported() {
        let result = PulsedLaser::new().get_prf();

        assert!(matches!(result, Err(LaserError::NotConnected)));
    }

    #[test]
    fn missing_reply_is_an_io_error() {
        let (mut laser, _far_end) = laser_with_reply("");

        assert!(matches!(laser.get_prf(), Err(LaserError::Io(_))));
    }

    #[test]
    fn status_word_int_accepts_full_16_bit_range() {
        let (mut laser, _far_end) = laser_with_reply("65535\r\n");

        assert_eq!(laser.query_status_word_int().unwrap(), 65535);
    }

    #[test]
    fn serial_number_accepts_six_digits() {
        let (mut laser, _far_end) = laser_with_reply("123456\r\n");

        assert_eq!(laser.read_serial_number().unwrap(), 123456);
    }
}
