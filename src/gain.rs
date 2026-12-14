use windows::{
    Devices::Enumeration::{DeviceInformation, DeviceInformationKind},
    Foundation::Collections::IIterable,
    Win32::{
        Media::Audio::{
            DEVICE_STATE_ACTIVE, Endpoints::IAudioEndpointVolume, IMMDeviceEnumerator, IMMEndpoint,
            MMDeviceEnumerator, eCapture,
        },
        System::Com::{CLSCTX_ALL, CoCreateInstance},
    },
    core::{HSTRING, Interface},
};

use crate::{
    Result,
    devices::{Device, string_property},
};

const AUDIO_ENDPOINTS: &str =
    r#"System.Devices.ClassGuid:="{c166523c-fe0c-4a94-a586-f1a80cfbbf3e}""#;
const PARENT: &str = "System.Devices.Parent";

struct EndpointId {
    parent: String,
    id: HSTRING,
}

pub struct Endpoints {
    enumerator: IMMDeviceEnumerator,
    ids: Vec<EndpointId>,
}

impl Endpoints {
    pub fn discover() -> Result<Self> {
        // A2DP sink endpoints can be hidden from EnumAudioEndpoints, even while streaming.
        let devices = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(
            &HSTRING::from(AUDIO_ENDPOINTS),
            &IIterable::<HSTRING>::from(vec![HSTRING::from(PARENT)]),
            DeviceInformationKind::Device,
        )?
        .join()?;
        let mut ids = Vec::new();
        for device in devices {
            let instance = device.Id()?.to_string_lossy();
            let Some(endpoint_id) = instance.strip_prefix(r"SWD\MMDEVAPI\") else {
                continue;
            };
            if let Ok(parent) = string_property(&device, PARENT) {
                ids.push(EndpointId {
                    parent,
                    id: HSTRING::from(endpoint_id),
                });
            }
        }
        let enumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        Ok(Self { enumerator, ids })
    }

    pub fn current(&self, device: &Device) -> Result<f32> {
        self.for_device(device)?.current()
    }

    pub fn for_device(&self, device: &Device) -> Result<Gain> {
        let instance = device.playback_instance()?;
        let mut capture = None;
        for EndpointId { parent, id } in &self.ids {
            if !parent.eq_ignore_ascii_case(&instance) {
                continue;
            }
            let endpoint = unsafe { self.enumerator.GetDevice(id)? };
            let flow = unsafe { endpoint.cast::<IMMEndpoint>()?.GetDataFlow()? };
            if flow != eCapture || unsafe { endpoint.GetState()? } != DEVICE_STATE_ACTIVE {
                continue;
            }
            if capture.replace(endpoint).is_some() {
                return Err("Multiple active A2DP inputs match this device.".into());
            }
        }
        let endpoint = capture.ok_or_else(|| {
            format!(
                "No active A2DP input for {}. Run 'set {} on' and start playback on the device.",
                device.id, device.id
            )
        })?;
        Ok(Gain(unsafe { endpoint.Activate(CLSCTX_ALL, None)? }))
    }
}

pub struct Gain(IAudioEndpointVolume);

impl Gain {
    pub fn current(&self) -> Result<f32> {
        Ok(unsafe { self.0.GetMasterVolumeLevel()? })
    }

    pub fn range(&self) -> Result<GainRange> {
        let mut range = GainRange::default();
        unsafe {
            self.0
                .GetVolumeRange(&mut range.min, &mut range.max, &mut range.step)?
        };
        Ok(range)
    }

    pub fn set(&self, db: f32) -> Result<f32> {
        let target = self.range()?.target(db)?;
        unsafe { self.0.SetMasterVolumeLevel(target, std::ptr::null())? };
        self.current()
    }
}

#[derive(Default)]
pub struct GainRange {
    min: f32,
    max: f32,
    step: f32,
}

impl GainRange {
    fn target(&self, db: f32) -> Result<f32> {
        let Self { min, max, step } = *self;
        if !db.is_finite() || !(min..=max).contains(&db) {
            return Err(format!("Gain must be in the range {self}.").into());
        }
        if step <= 0.0 || !step.is_finite() {
            return Ok(db);
        }
        let target = (min + ((db - min) / step).round() * step).clamp(min, max);
        if db == 0.0 {
            if target.abs() > f32::EPSILON * min.abs().max(max.abs()) {
                return Err("This input has no 0 dB step.".into());
            }
            return Ok(0.0);
        }
        Ok(target)
    }
}

impl std::fmt::Display for GainRange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} to {} dB (step: {} dB)",
            self.min, self.max, self.step
        )
    }
}
