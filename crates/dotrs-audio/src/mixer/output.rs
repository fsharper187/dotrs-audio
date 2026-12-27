use dotrs_audio_core::{AudioDeviceId, AudioError, AudioErrorKind, AudioOutputOptions, ShareMode};

use crate::mixer::engine::AudioMixer;
use crate::mixer::options::AudioMixerOptions;
use crate::stream::AudioOutputStream;

impl AudioMixer {
    /// 明示デバイス選択・再接続ポリシーを反映した出力ストリーム付きでミキサーを構築します。
    pub fn create_with_output(
        options: &AudioMixerOptions,
        output_options: &AudioOutputOptions,
    ) -> Result<Self, AudioError> {
        let mut mixer = Self::create(options)?;
        let merged = output_options
            .clone()
            .with_sample_rate(options.sample_rate())
            .with_channels(options.channels())
            .with_device(options.device().clone())
            .with_reconnect_policy(*options.reconnect_policy());
        let stream = AudioOutputStream::create(&merged)?;
        mixer.output_stream = Some(stream);
        Ok(mixer)
    }

    /// 既存ミキサーへ指定オプションの出力ストリームを開いて接続します。
    pub fn open_output(&mut self, output_options: &AudioOutputOptions) -> Result<(), AudioError> {
        let stream = AudioOutputStream::create(output_options)?;
        self.output_stream = Some(stream);
        Ok(())
    }

    /// 既存の `AudioOutputStream` をミキサーへ接続します。
    pub fn attach_output_stream(&mut self, stream: AudioOutputStream) {
        self.output_stream = Some(stream);
    }

    /// 接続中の `AudioOutputStream` を取り外して返します。
    pub fn detach_output_stream(&mut self) -> Option<AudioOutputStream> {
        self.output_stream.take()
    }

    /// 接続中の出力ストリームを閉じます。
    pub fn close_output(&mut self) {
        if let Some(mut stream) = self.output_stream.take() {
            stream.close();
        }
    }

    /// 接続中の出力ストリームへの参照を返します。
    pub const fn output_stream(&self) -> Option<&AudioOutputStream> {
        self.output_stream.as_ref()
    }

    /// 接続中の出力ストリームへの可変参照を返します。
    pub fn output_stream_mut(&mut self) -> Option<&mut AudioOutputStream> {
        self.output_stream.as_mut()
    }

    /// 接続中出力ストリームの空き容量へ波形を直送します。
    pub fn fill_output(&mut self) -> Result<usize, AudioError> {
        let Some(mut stream) = self.output_stream.take() else {
            return Err(AudioError::new(
                AudioErrorKind::DeviceUnavailable,
                "ミキサーに出力ストリームが接続されていません",
            ));
        };
        let result = self.fill_stream(&mut stream);
        self.output_stream = Some(stream);
        result
    }

    /// 接続中出力ストリームの滞留フレーム数を目標値まで補充します。
    pub fn fill_output_up_to(
        &mut self,
        target_buffered_frames: usize,
    ) -> Result<usize, AudioError> {
        let Some(mut stream) = self.output_stream.take() else {
            return Err(AudioError::new(
                AudioErrorKind::DeviceUnavailable,
                "ミキサーに出力ストリームが接続されていません",
            ));
        };
        let result = self.fill_stream_up_to(&mut stream, target_buffered_frames);
        self.output_stream = Some(stream);
        result
    }

    /// 接続中出力ストリームのデバイス側を `device_frames` 分ポンプします。
    pub fn pump_output_device_frames(&mut self, device_frames: usize) -> Result<usize, AudioError> {
        let Some(stream) = self.output_stream.as_mut() else {
            return Err(AudioError::new(
                AudioErrorKind::DeviceUnavailable,
                "ミキサーに出力ストリームが接続されていません",
            ));
        };
        stream.pump_device_frames(device_frames)
    }

    /// 接続中出力ストリームが現在使用しているデバイス ID を返します。
    pub fn active_device_id(&self) -> Option<&AudioDeviceId> {
        self.output_stream.as_ref()?.active_device_id()
    }

    /// 接続中出力ストリームが現在使用しているデバイス表示名を返します。
    pub fn active_device_name(&self) -> Option<&str> {
        self.output_stream.as_ref()?.active_device_name()
    }

    /// 接続中出力ストリームの実効共有／排他モードを返します。
    pub fn effective_share_mode(&self) -> Option<ShareMode> {
        self.output_stream
            .as_ref()
            .map(AudioOutputStream::effective_share_mode)
    }

    /// 接続中出力ストリームが再接続フェーズにあるかを返します。
    pub fn is_reconnecting(&self) -> bool {
        self.output_stream
            .as_ref()
            .map(AudioOutputStream::is_reconnecting)
            .unwrap_or(false)
    }

    /// 接続中出力ストリームの累計再接続成功回数を返します。
    pub fn reconnect_count(&self) -> u64 {
        self.output_stream
            .as_ref()
            .map(AudioOutputStream::reconnect_count)
            .unwrap_or(0)
    }

    /// 接続中出力ストリームの現在の連続再試行回数を返します。
    pub fn reconnect_attempts(&self) -> u32 {
        self.output_stream
            .as_ref()
            .map(AudioOutputStream::reconnect_attempts)
            .unwrap_or(0)
    }

    /// 接続中出力ストリームの再接続試行を即時 1 回実行します。
    pub fn try_reconnect_now(&mut self) -> Result<bool, AudioError> {
        let Some(stream) = self.output_stream.as_mut() else {
            return Err(AudioError::new(
                AudioErrorKind::DeviceUnavailable,
                "ミキサーに出力ストリームが接続されていません",
            ));
        };
        stream.try_reconnect_now()
    }
}
