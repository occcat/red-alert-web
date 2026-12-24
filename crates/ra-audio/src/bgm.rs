//! Background music (BGM) playlist controller supporting both built-in PCM mixing and
//! host-delegated compressed Opus/MP3 streaming commands.

use crate::resample::StereoClip;

/// Playback state of the BGM subsystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BgmState {
    #[default]
    Stopped,
    Playing,
    Paused,
}

/// One music track in the playlist (e.g. Hell March 2, Grinder, Mental Omega themes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BgmTrack {
    pub id: u16,
    pub title: String,
    /// Optional asset path for external WebAudio/Opus streaming hosts.
    pub asset_path: String,
    /// Optional decoded 44.1 kHz stereo PCM clip for direct mixer playback.
    pub clip: Option<StereoClip>,
}

/// Command emitted to an external host (e.g., Web `<audio>` / Opus decoder) when BGM state changes.
#[derive(Debug, Clone, PartialEq)]
pub enum BgmCommand {
    Play {
        track_index: usize,
        asset_path: String,
        looping: bool,
    },
    Pause,
    Resume,
    Stop,
    SetVolume(f32),
}

/// Manages the BGM playlist, looping flag, volume, and host command queue.
#[derive(Debug, Clone)]
pub struct BgmController {
    playlist: Vec<BgmTrack>,
    current_index: Option<usize>,
    state: BgmState,
    looping: bool,
    volume: f32,
    pending_commands: Vec<BgmCommand>,
}

impl Default for BgmController {
    fn default() -> Self {
        Self::new()
    }
}

impl BgmController {
    pub fn new() -> Self {
        Self {
            playlist: Vec::new(),
            current_index: None,
            state: BgmState::Stopped,
            looping: true,
            volume: 0.7,
            pending_commands: Vec::new(),
        }
    }

    /// Replaces the current playlist and stops playback.
    pub fn set_playlist(&mut self, tracks: Vec<BgmTrack>) {
        self.playlist = tracks;
        self.current_index = None;
        self.state = BgmState::Stopped;
    }

    /// Appends a track to the playlist and returns its index.
    pub fn push_track(&mut self, track: BgmTrack) -> usize {
        let idx = self.playlist.len();
        self.playlist.push(track);
        idx
    }

    /// Starts playing `track_index` if it exists in the playlist.
    pub fn play_track(&mut self, track_index: usize, looping: bool) -> bool {
        let Some(track) = self.playlist.get(track_index) else {
            return false;
        };
        self.current_index = Some(track_index);
        self.looping = looping;
        self.state = BgmState::Playing;
        self.pending_commands.push(BgmCommand::Play {
            track_index,
            asset_path: track.asset_path.clone(),
            looping,
        });
        true
    }

    /// Advances to the next track in the playlist (wrapping around).
    pub fn next_track(&mut self) -> bool {
        if self.playlist.is_empty() {
            return false;
        }
        let next = match self.current_index {
            Some(i) => (i + 1) % self.playlist.len(),
            None => 0,
        };
        self.play_track(next, self.looping)
    }

    /// Pauses current BGM playback.
    pub fn pause(&mut self) {
        if self.state == BgmState::Playing {
            self.state = BgmState::Paused;
            self.pending_commands.push(BgmCommand::Pause);
        }
    }

    /// Resumes paused BGM playback.
    pub fn resume(&mut self) {
        if self.state == BgmState::Paused {
            self.state = BgmState::Playing;
            self.pending_commands.push(BgmCommand::Resume);
        }
    }

    /// Stops current BGM playback.
    pub fn stop(&mut self) {
        self.state = BgmState::Stopped;
        self.pending_commands.push(BgmCommand::Stop);
    }

    /// Sets BGM volume clamped to `[0.0, 1.0]`.
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
        self.pending_commands
            .push(BgmCommand::SetVolume(self.volume));
    }

    #[inline]
    pub fn volume(&self) -> f32 {
        self.volume
    }

    #[inline]
    pub fn state(&self) -> BgmState {
        self.state
    }

    #[inline]
    pub fn is_looping(&self) -> bool {
        self.looping
    }

    pub fn current_track(&self) -> Option<&BgmTrack> {
        self.current_index.and_then(|idx| self.playlist.get(idx))
    }

    pub fn current_index(&self) -> Option<usize> {
        self.current_index
    }

    pub fn track_count(&self) -> usize {
        self.playlist.len()
    }

    /// Drains pending commands for external audio hosts.
    pub fn drain_commands(&mut self) -> Vec<BgmCommand> {
        std::mem::take(&mut self.pending_commands)
    }
}
