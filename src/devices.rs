use std::{fmt, str::FromStr};

use windows::{
    Devices::{
        Bluetooth::{BluetoothDevice, BluetoothLEDevice},
        Enumeration::{DeviceInformation, DeviceInformationCollection},
        Radios::{Radio, RadioKind, RadioState},
    },
    Foundation::{Collections::IIterable, IPropertyValue},
    Media::Audio::AudioPlaybackConnection,
    core::{GUID, HSTRING, Interface, Result},
};

const PAIRED: &str = "System.Devices.Aep.IsPaired";
const ADDRESS: &str = "System.Devices.Aep.DeviceAddress";
const CONNECTED: &str = "System.Devices.Aep.IsConnected";
const CONTAINER: &str = "System.Devices.Aep.ContainerId";
const AUDIO_CONTAINER: &str = "System.Devices.ContainerId";
const AUDIO_ADDRESS: &str = "System.DeviceInterface.Bluetooth.DeviceAddress";
const INSTANCE_ID: &str = "System.Devices.DeviceInstanceId";

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct DeviceId(String);

impl FromStr for DeviceId {
    type Err = &'static str;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        let address = value.replace([':', '-'], "");
        if address.len() != 12 || !address.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Expected a Bluetooth address such as AABBCCDDEEFF.");
        }
        Ok(Self(address.to_ascii_uppercase()))
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

pub struct Device {
    pub id: DeviceId,
    pub name: String,
    pub connected: bool,
    pub playback: Option<DeviceInformation>,
    container: Option<GUID>,
}

pub struct Devices {
    pub radio_on: bool,
    pub paired: Vec<Device>,
}

fn bluetooth_on() -> Result<bool> {
    for radio in Radio::GetRadiosAsync()?.join()? {
        if radio.Kind()? == RadioKind::Bluetooth && radio.State()? == RadioState::On {
            return Ok(true);
        }
    }
    Ok(false)
}

fn find(selector: HSTRING, properties: &[&str]) -> Result<DeviceInformationCollection> {
    let properties = IIterable::<HSTRING>::from(
        properties
            .iter()
            .copied()
            .map(HSTRING::from)
            .collect::<Vec<_>>(),
    );
    DeviceInformation::FindAllAsyncAqsFilterAndAdditionalProperties(&selector, &properties)?.join()
}

fn property(device: &DeviceInformation, key: &str) -> Result<IPropertyValue> {
    device.Properties()?.Lookup(&HSTRING::from(key))?.cast()
}

pub fn string_property(device: &DeviceInformation, key: &str) -> Result<String> {
    Ok(property(device, key)?.GetString()?.to_string_lossy())
}

impl Device {
    fn matches(&self, address: Option<&DeviceId>, container: Option<GUID>) -> bool {
        address == Some(&self.id) || (container.is_some() && self.container == container)
    }

    pub fn playback_interface(&self) -> crate::Result<&DeviceInformation> {
        self.playback
            .as_ref()
            .ok_or_else(|| "This device has no available A2DP source interface.".into())
    }

    pub fn playback_instance(&self) -> crate::Result<String> {
        Ok(string_property(self.playback_interface()?, INSTANCE_ID)?)
    }
}

fn container(device: &DeviceInformation, key: &str) -> Option<GUID> {
    property(device, key)
        .ok()?
        .GetGuid()
        .ok()
        .filter(|id| *id != GUID::zeroed())
}

fn address(device: &DeviceInformation, key: &str) -> Option<DeviceId> {
    string_property(device, key).ok()?.parse().ok()
}

pub fn lookup(id: &DeviceId) -> crate::Result<Device> {
    enumerate()?.into_device(id)
}

impl Devices {
    pub fn into_device(self, id: &DeviceId) -> crate::Result<Device> {
        self.paired
            .into_iter()
            .find(|device| device.id == *id)
            .ok_or_else(|| {
                format!("No paired device found for ID {id}. Use 'list' to see device IDs.").into()
            })
    }
}

fn flag(device: &DeviceInformation, key: &str) -> bool {
    property(device, key)
        .and_then(|value| value.GetBoolean())
        .unwrap_or(false)
}

pub fn enumerate() -> Result<Devices> {
    let radio_on = bluetooth_on()?;
    let mut paired: Vec<Device> = Vec::new();
    // Prefer the classic Bluetooth address when a device also has a BLE endpoint.
    for selector in [
        BluetoothDevice::GetDeviceSelectorFromPairingState(true)?,
        BluetoothLEDevice::GetDeviceSelectorFromPairingState(true)?,
    ] {
        for endpoint in find(selector, &[ADDRESS, CONNECTED, CONTAINER, PAIRED])? {
            if !flag(&endpoint, PAIRED) {
                continue;
            }
            let Some(id) = address(&endpoint, ADDRESS) else {
                continue;
            };
            let group = container(&endpoint, CONTAINER);
            let connected = radio_on && flag(&endpoint, CONNECTED);
            if let Some(device) = paired.iter_mut().find(|d| d.matches(Some(&id), group)) {
                device.connected |= connected;
                device.container = device.container.or(group);
            } else {
                paired.push(Device {
                    id,
                    name: endpoint.Name().unwrap_or_default().to_string_lossy(),
                    connected,
                    playback: None,
                    container: group,
                });
            }
        }
    }

    if radio_on {
        for interface in find(
            AudioPlaybackConnection::GetDeviceSelector()?,
            &[AUDIO_CONTAINER, AUDIO_ADDRESS, INSTANCE_ID],
        )? {
            let group = container(&interface, AUDIO_CONTAINER);
            let address = address(&interface, AUDIO_ADDRESS);
            if let Some(device) = paired
                .iter_mut()
                .find(|d| d.matches(address.as_ref(), group))
            {
                device.playback = Some(interface);
            }
        }
    }
    paired.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(Devices { radio_on, paired })
}
