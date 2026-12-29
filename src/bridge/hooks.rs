//! Connects rs-matter's on/off and level clusters to a [`DeviceState`].

use std::sync::{Arc, Mutex};

use rs_matter::dm::clusters::app::level_control::{self, LevelControlHooks};
use rs_matter::dm::clusters::app::on_off::{self, EffectVariantEnum, OnOffHooks, StartUpOnOffEnum};
use rs_matter::dm::Cluster;
use rs_matter::error::Error;
use rs_matter::tlv::Nullable;
use rs_matter::with;

use crate::bridge::state::{DeviceState, MAX_LEVEL};

pub struct MqttOnOff {
    state: Arc<DeviceState>,
    // In memory only: the device keeps its state when boss restarts.
    start_up: Mutex<Option<StartUpOnOffEnum>>,
}

impl MqttOnOff {
    pub fn new(state: Arc<DeviceState>) -> Self {
        MqttOnOff {
            state,
            start_up: Mutex::new(None),
        }
    }
}

impl OnOffHooks for MqttOnOff {
    // The light device types require the LIGHTING feature, which gates the
    // GlobalSceneControl/OnTime/OffWaitTime/StartUpOnOff attributes and the
    // OffWithEffect/OnWithRecallGlobalScene/OnWithTimedOff commands. The library
    // `OnOffHandler` implements them all.
    const CLUSTER: Cluster<'static> = on_off::FULL_CLUSTER
        .with_revision(6)
        .with_features(on_off::Feature::LIGHTING.bits())
        .with_attrs(with!(
            required;
            on_off::AttributeId::OnOff
                | on_off::AttributeId::GlobalSceneControl
                | on_off::AttributeId::OnTime
                | on_off::AttributeId::OffWaitTime
                | on_off::AttributeId::StartUpOnOff
        ))
        .with_cmds(with!(
            on_off::CommandId::Off
                | on_off::CommandId::On
                | on_off::CommandId::Toggle
                | on_off::CommandId::OffWithEffect
                | on_off::CommandId::OnWithRecallGlobalScene
                | on_off::CommandId::OnWithTimedOff
        ));

    fn on_off(&self) -> bool {
        self.state.get().on
    }

    fn set_on_off(&self, on: bool) {
        self.state.command_on_off(on);
    }

    fn start_up_on_off(&self) -> Nullable<StartUpOnOffEnum> {
        Nullable::new(*self.start_up.lock().expect("start-up lock poisoned"))
    }

    fn set_start_up_on_off(&self, value: Nullable<StartUpOnOffEnum>) -> Result<(), Error> {
        *self.start_up.lock().expect("start-up lock poisoned") = value.into_option();
        Ok(())
    }

    async fn handle_off_with_effect(&self, _effect: EffectVariantEnum) {
        // The devices have no fade effect that boss could start.
    }

    async fn run<F: Fn(on_off::OutOfBandMessage)>(&self, notify: F) {
        loop {
            self.state.on_off_reported().await;
            notify(on_off::OutOfBandMessage::Update);
        }
    }
}

pub struct MqttLevel {
    state: Arc<DeviceState>,
    // In memory only, like `MqttOnOff::start_up`.
    start_up: Mutex<Option<u8>>,
}

impl MqttLevel {
    pub fn new(state: Arc<DeviceState>) -> Self {
        MqttLevel {
            state,
            start_up: Mutex::new(None),
        }
    }
}

impl LevelControlHooks for MqttLevel {
    const MIN_LEVEL: u8 = 1;
    const MAX_LEVEL: u8 = MAX_LEVEL;
    // Levels per second, for a Move command without a rate.
    const FASTEST_RATE: u8 = 50;
    // The Dimmable Light device type requires both features. LIGHTING gates RemainingTime
    // and StartUpCurrentLevel.
    const CLUSTER: Cluster<'static> = level_control::FULL_CLUSTER
        .with_features(
            level_control::Feature::LIGHTING.bits() | level_control::Feature::ON_OFF.bits(),
        )
        .with_attrs(with!(
            required;
            level_control::AttributeId::CurrentLevel
                | level_control::AttributeId::RemainingTime
                | level_control::AttributeId::MinLevel
                | level_control::AttributeId::MaxLevel
                | level_control::AttributeId::OnLevel
                | level_control::AttributeId::Options
                | level_control::AttributeId::StartUpCurrentLevel
        ))
        .with_cmds(with!(
            level_control::CommandId::MoveToLevel
                | level_control::CommandId::Move
                | level_control::CommandId::Step
                | level_control::CommandId::Stop
                | level_control::CommandId::MoveToLevelWithOnOff
                | level_control::CommandId::MoveWithOnOff
                | level_control::CommandId::StepWithOnOff
                | level_control::CommandId::StopWithOnOff
        ));

    // rs-matter passes the returned level to `set_current_level` right away.
    fn set_device_level(&self, level: u8) -> Result<Option<u8>, ()> {
        self.state.command();
        Ok(Some(level))
    }

    fn current_level(&self) -> Option<u8> {
        Some(self.state.get().level)
    }

    fn set_current_level(&self, level: Option<u8>) {
        // Never `None`: rs-matter gets every level from the two functions above.
        if let Some(level) = level {
            self.state.set_level(level);
        }
    }

    fn start_up_current_level(&self) -> Result<Option<u8>, Error> {
        Ok(*self.start_up.lock().expect("start-up lock poisoned"))
    }

    fn set_start_up_current_level(&self, value: Option<u8>) -> Result<(), Error> {
        *self.start_up.lock().expect("start-up lock poisoned") = value;
        Ok(())
    }

    async fn run<F: Fn(level_control::OutOfBandMessage)>(&self, notify: F) {
        loop {
            let level = self.state.level_reported().await;
            notify(level_control::OutOfBandMessage::Update(level));
        }
    }
}
