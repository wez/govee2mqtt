use crate::hass_mqtt::climate::mqtt_set_temperature;
use crate::hass_mqtt::enumerator::{enumerate_all_entites, enumerate_entities_for_device};
use crate::hass_mqtt::humidifier::{mqtt_device_set_work_mode, mqtt_humidifier_set_target};
use crate::hass_mqtt::instance::EntityList;
use crate::hass_mqtt::number::mqtt_number_command;
use crate::hass_mqtt::select::mqtt_set_mode_scene;
use crate::lan_api::DeviceColor;
use crate::opt_env_var;
use crate::platform_api::{from_json, DeviceType};
use crate::service::device::Device as ServiceDevice;
use crate::service::state::StateHandle;
use crate::temperature::TemperatureScale;
use anyhow::Context;
use async_channel::Receiver;
use mosquitto_rs::router::{MqttRouter, Params, Payload, State};
use mosquitto_rs::{Client, Event, QoS};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

const HASS_REGISTER_DELAY: tokio::time::Duration = tokio::time::Duration::from_secs(15);

#[derive(clap::Parser, Debug)]
pub struct HassArguments {
    /// The mqtt broker hostname or address.
    /// You may also set this via the GOVEE_MQTT_HOST environment variable.
    #[arg(long, global = true)]
    mqtt_host: Option<String>,

    /// The mqtt broker port
    /// You may also set this via the GOVEE_MQTT_PORT environment variable.
    /// If unspecified, uses 1883
    #[arg(long, global = true)]
    mqtt_port: Option<u16>,

    /// The username to authenticate against the broker
    /// You may also set this via the GOVEE_MQTT_USER environment variable.
    #[arg(long, global = true)]
    mqtt_username: Option<String>,

    /// The password to authenticate against the broker
    /// You may also set this via the GOVEE_MQTT_PASSWORD environment variable.
    #[arg(long, global = true)]
    mqtt_password: Option<String>,

    #[arg(long, global = true)]
    mqtt_bind_address: Option<String>,

    #[arg(long, global = true, default_value = "homeassistant")]
    hass_discovery_prefix: String,

    /// The temperature scale to use when showing temperature values as
    /// entities in home assistant. Can be either "C" or "F" for Celsius
    /// or Fahrenheit respectively.
    /// You may also set this vai the GOVEE_TEMPERATURE_SCALE environment
    /// variable.
    #[arg(long, global = true)]
    temperature_scale: Option<String>,
}

impl HassArguments {
    pub fn opt_mqtt_host(&self) -> anyhow::Result<Option<String>> {
        match &self.mqtt_host {
            Some(h) => Ok(Some(h.to_string())),
            None => opt_env_var("GOVEE_MQTT_HOST"),
        }
    }

    pub fn mqtt_host(&self) -> anyhow::Result<String> {
        self.opt_mqtt_host()?.ok_or_else(|| {
            anyhow::anyhow!(
                "Please specify the mqtt broker either via the \
                --mqtt-host parameter or by setting $GOVEE_MQTT_HOST"
            )
        })
    }

    pub fn mqtt_port(&self) -> anyhow::Result<u16> {
        match self.mqtt_port {
            Some(p) => Ok(p),
            None => Ok(opt_env_var("GOVEE_MQTT_PORT")?.unwrap_or(1883)),
        }
    }

    pub fn mqtt_username(&self) -> anyhow::Result<Option<String>> {
        match self.mqtt_username.clone() {
            Some(u) => Ok(Some(u)),
            None => opt_env_var("GOVEE_MQTT_USER"),
        }
    }

    pub fn mqtt_password(&self) -> anyhow::Result<Option<String>> {
        match self.mqtt_password.clone() {
            Some(u) => Ok(Some(u)),
            None => opt_env_var("GOVEE_MQTT_PASSWORD"),
        }
    }

    pub fn temperature_scale(&self) -> anyhow::Result<TemperatureScale> {
        match &self.temperature_scale {
            Some(s) => Ok(s.parse()?),
            None => {
                Ok(opt_env_var("GOVEE_TEMPERATURE_SCALE")?.unwrap_or(TemperatureScale::Celsius))
            }
        }
    }
}

#[derive(Clone)]
pub struct HassClient {
    client: Client,
}

impl HassClient {
    async fn register_with_hass(&self, state: &StateHandle) -> anyhow::Result<()> {
        let entities = enumerate_all_entites(state).await?;

        // Register the configs
        log::trace!("register_with_hass: register entities");
        entities.publish_config(state, self).await?;

        // Allow hass extra time to register the entities before
        // we mark them as available
        let delay = tokio::time::Duration::from_millis((10 * entities.len()) as u64);
        log::info!(
            "Wait {delay:?} for hass to settle on {} entity configs",
            entities.len()
        );
        tokio::time::sleep(delay).await;

        // Mark as available
        log::trace!("register_with_hass: mark as online");
        self.publish(availability_topic(), "online")
            .await
            .context("online -> availability_topic")?;

        // report initial state
        log::trace!("register_with_hass: reporting state");
        entities.notify_state(self).await.context("notify_state")?;

        log::trace!("register_with_hass: done");

        Ok(())
    }

    pub async fn publish<T: AsRef<str> + std::fmt::Display, P: AsRef<[u8]> + std::fmt::Display>(
        &self,
        topic: T,
        payload: P,
    ) -> anyhow::Result<()> {
        log::trace!("{topic} -> {payload}");
        self.client
            .publish(topic, payload, QoS::AtMostOnce, false)
            .await?;
        Ok(())
    }

    pub async fn publish_obj<T: AsRef<str> + std::fmt::Display, P: Serialize>(
        &self,
        topic: T,
        payload: P,
    ) -> anyhow::Result<()> {
        let payload = serde_json::to_string(&payload)?;
        log::trace!("{topic} -> {payload}");
        self.client
            .publish(topic, payload, QoS::AtMostOnce, false)
            .await?;
        Ok(())
    }

    pub async fn advise_hass_of_light_state(
        &self,
        device: &ServiceDevice,
        state: &StateHandle,
    ) -> anyhow::Result<()> {
        let mut entities = EntityList::new();
        enumerate_entities_for_device(device, state, &mut entities).await?;
        entities.notify_state(self).await?;

        Ok(())
    }
}

pub fn topic_safe_string(s: &str) -> String {
    let mut result = String::new();
    for c in s.chars() {
        if c == ':' || c == ' ' || c == '\\' || c == '/' || c == '\'' || c == '"' {
            result.push('_');
        } else {
            result.push(c.to_ascii_lowercase());
        }
    }
    result
}

pub fn topic_safe_id(device: &ServiceDevice) -> String {
    let mut id = device.id.to_string();
    id.retain(|c| c != ':');
    id.retain(|c| c != ' ');
    id
}

pub fn switch_instance_state_topic(device: &ServiceDevice, instance: &str) -> String {
    format!(
        "gv2mqtt/switch/{id}/{instance}/state",
        id = topic_safe_id(device)
    )
}

pub fn light_state_topic(device: &ServiceDevice) -> String {
    format!("gv2mqtt/light/{id}/state", id = topic_safe_id(device))
}

pub fn light_segment_state_topic(device: &ServiceDevice, segment: u32) -> String {
    format!(
        "gv2mqtt/light/{id}/state/{segment}",
        id = topic_safe_id(device)
    )
}

/// All entities use the same topic so that we can mark unavailable
/// via last-will
pub fn availability_topic() -> String {
    "gv2mqtt/availability".to_string()
}

pub fn oneclick_topic() -> String {
    "gv2mqtt/oneclick".to_string()
}

pub fn purge_cache_topic() -> String {
    "gv2mqtt/purge-caches".to_string()
}

#[derive(Deserialize)]
pub struct IdParameter {
    pub id: String,
}

/// Someone clicked the "Request Platform API State" button
async fn mqtt_request_platform_data(
    Params(IdParameter { id }): Params<IdParameter>,
    State(state): State<StateHandle>,
) -> anyhow::Result<()> {
    let device = state.resolve_device_read_only(&id).await?;
    log::info!("Request Platform API State for {device}");
    if !state.poll_platform_api(&device).await? {
        log::warn!("Unable to poll platform API for {device}");
    }
    Ok(())
}

#[derive(Deserialize, Debug, Clone)]
struct HassLightCommand {
    state: String,
    color_temp: Option<u32>,
    color: Option<DeviceColor>,
    effect: Option<String>,
    brightness: Option<u8>,
    /// Home Assistant's `transition` attribute: the fade duration in
    /// seconds. See `ramp_brightness` for how it is honored.
    transition: Option<f64>,
}

/// The maximum accepted transition duration, in seconds. HA itself allows
/// arbitrarily large values; we clamp so that a stray number cannot keep
/// a transition task running essentially forever.
const TRANSITION_MAX_SECONDS: f64 = 3600.0;
/// Govee's LAN API guidance says consecutive commands should be at least
/// a second apart; we never send ramp steps any faster than this.
const TRANSITION_MIN_INTERVAL: Duration = Duration::from_secs(1);
/// For transitions long enough to allow it, aim for this many steps...
const TRANSITION_TARGET_STEPS: usize = 10;
/// ...and never exceed this many, regardless of how long the transition is.
const TRANSITION_MAX_STEPS: usize = 20;

/// The brightness that a transition starts from when the device is off
const TRANSITION_FROM_OFF: u8 = 1;

/// Clamp a caller supplied transition duration to a sane range.
pub fn clamp_transition_seconds(seconds: f64) -> f64 {
    if seconds.is_finite() {
        seconds.clamp(0.0, TRANSITION_MAX_SECONDS)
    } else {
        0.0
    }
}

/// Plan a stepped brightness ramp of the given `duration`.
///
/// Returns `(num_steps, interval_between_steps)`. Longer transitions get
/// `TRANSITION_TARGET_STEPS..=TRANSITION_MAX_STEPS` evenly spaced steps;
/// the interval never drops below `TRANSITION_MIN_INTERVAL`, so shorter
/// transitions get fewer steps, degrading to a single final set when the
/// duration can't fit even one step at that rate.
pub fn transition_plan(duration: Duration) -> (usize, Duration) {
    let secs = duration.as_secs_f64().max(0.0);
    if secs <= 0.0 {
        return (1, Duration::ZERO);
    }

    let desired = (secs.round() as usize)
        .max(TRANSITION_TARGET_STEPS)
        .min(TRANSITION_MAX_STEPS);
    let mut interval = duration / (desired as u32);
    if interval < TRANSITION_MIN_INTERVAL {
        interval = TRANSITION_MIN_INTERVAL;
    }

    let steps = (secs / interval.as_secs_f64()).floor() as usize;
    if steps == 0 {
        // Too short for a step: go straight to the final value, rather
        // than make the change wait for longer than was asked for
        return (1, Duration::ZERO);
    }
    (steps, interval)
}

/// Compute the brightness values to send for a ramp from `from` to `to`
/// in `steps` linearly spaced increments.
///
/// The result always ends exactly at `to`, never repeats a value twice in
/// a row (rounding can collapse adjacent steps for short ranges), and is
/// monotonic in the direction of the ramp.
pub fn ramp_values(from: u8, to: u8, steps: usize) -> Vec<u8> {
    let steps = steps.max(1);
    let mut values = Vec::with_capacity(steps);

    for i in 1..=steps {
        let v = from as f64 + (to as f64 - from as f64) * (i as f64 / steps as f64);
        let v = v.round().clamp(0.0, 255.0) as u8;
        if values.last() != Some(&v) {
            values.push(v);
        }
    }
    if values.last() != Some(&to) {
        values.push(to);
    }
    values
}

/// Bridge-side stepped brightness ramp used to honor HA's `transition`
/// attribute.
///
/// The Govee LAN protocol has no native fade/transition primitive for raw
/// brightness (and none for color either), so we synthesize the fade by
/// sending a series of brightness commands, spaced per `transition_plan`.
/// Each step goes through the normal control path, so the device keeps
/// reporting its live state and HA sees the brightness moving during the
/// ramp.
///
/// Color and color temperature are applied immediately at the start of
/// the ramp (final values): interpolating them too would multiply the
/// command count per step for a benefit that is much less perceptible
/// than the brightness ramp on the devices this was designed against
/// (e.g. H1630 bar light), and power on/off keeps whatever natural fade
/// the device itself applies.
///
/// The ramp runs in its own task and takes the device permit for each
/// step rather than for its whole duration, so that other commands for
/// the device are not held up behind it. It stops as soon as a control
/// request newer than `generation` has been made for the device.
async fn ramp_brightness(
    state: &StateHandle,
    device_id: &str,
    generation: u64,
    from: u8,
    to: u8,
    duration: Duration,
) -> anyhow::Result<()> {
    let (steps, interval) = transition_plan(duration);
    let values = ramp_values(from, to, steps);

    // Each value has its point in time, measured from the start: a step
    // takes a while, as it waits for the device to report the new
    // brightness, and that must not add to the length of the transition.
    // Rounding can leave fewer values than steps; they are spread over
    // the same time.
    let total = interval * steps as u32;
    let start = tokio::time::Instant::now();
    let count = values.len() as u32;

    for (n, value) in values.into_iter().enumerate() {
        if total > Duration::ZERO {
            tokio::time::sleep_until(start + total * (n as u32 + 1) / count).await;
        }
        let Some(device) = state
            .resolve_device_for_transition(device_id, generation)
            .await?
        else {
            log::info!("Transition for {device_id} was superseded by a newer command");
            return Ok(());
        };
        state.device_set_brightness(&device, value).await?;
    }
    Ok(())
}

/// HASS is sending a command to a light
async fn mqtt_light_command(
    Payload(payload): Payload<String>,
    Params(IdParameter { id }): Params<IdParameter>,
    State(state): State<StateHandle>,
) -> anyhow::Result<()> {
    let device = state.resolve_device_for_control(&id).await?;

    let command: HassLightCommand = serde_json::from_str(&payload)?;
    log::info!("Command for {device}: {payload}");

    let is_light = device.device_type() == DeviceType::Light;

    if command.state == "OFF" {
        if is_light {
            state
                .device_light_power_on(&device, false)
                .await
                .context("mqtt_light_command: state.device_power_on")?;
        } else {
            state
                .device_set_brightness(&device, 0)
                .await
                .context("mqtt_light_command: state.device_set_brightness")?;
        }
    } else {
        let transition = command
            .transition
            .filter(|t| *t > 0.0)
            .map(|t| Duration::from_secs_f64(clamp_transition_seconds(t)));

        // We can only synthesize a transition for devices that we control
        // via the LAN API and that carry a brightness target: the Govee
        // protocol has no native fade primitive, and the cloud (IoT and
        // Platform API) paths have tighter rate limits that make an open
        // loop of stepped commands there a bad idea. A scene/effect change
        // in the same command also opts out of the ramp.
        let ramp = match (
            transition,
            command.brightness,
            command.effect.as_ref(),
            device.lan_device.as_ref(),
        ) {
            (Some(duration), Some(target), None, Some(_)) => Some((duration, target)),
            _ => None,
        };

        if let Some((duration, target)) = ramp {
            // Color is part of the final state of the command, but has no
            // ramp primitive either, so it is applied immediately at the
            // start of the brightness ramp; see `ramp_brightness`.
            let is_off = device.device_state().is_none_or(|s| !s.on);
            let sets_color = command.color.is_some() || command.color_temp.is_some();
            if is_off && sets_color {
                // Setting the color powers the device on at the
                // brightness that it had when it was switched off, so
                // take it to where the ramp starts first
                state
                    .device_set_brightness(&device, TRANSITION_FROM_OFF)
                    .await
                    .context("mqtt_light_command: state.device_set_brightness")?;
            }
            if let Some(color) = &command.color {
                state
                    .device_set_color_rgb(&device, color.r, color.g, color.b)
                    .await
                    .context("mqtt_light_command: state.device_set_color_rgb")?;
            }
            if let Some(color_temp) = command.color_temp {
                state
                    .device_set_color_temperature(&device, mired_to_kelvin(color_temp))
                    .await
                    .context("mqtt_light_command: state.device_set_color_temperature")?;
            }

            let from = device
                .device_state()
                .filter(|s| s.on)
                .map(|s| s.brightness)
                .unwrap_or(TRANSITION_FROM_OFF);

            log::info!("Transitioning {device} brightness {from} -> {target} over {duration:?}");

            let state = state.clone();
            let device_id = device.id.clone();
            let generation = device.control_generation();
            tokio::spawn(async move {
                if let Err(err) =
                    ramp_brightness(&state, &device_id, generation, from, target, duration).await
                {
                    log::error!("Transition for {device_id} failed: {err:#}");
                }
            });
            return Ok(());
        }
        if transition.is_some() {
            log::info!(
                "Ignoring transition for {device}: stepping requires LAN control, \
                 a brightness target, and no scene/effect change"
            );
        }

        let mut power_on = true;

        if let Some(brightness) = command.brightness {
            state
                .device_set_brightness(&device, brightness)
                .await
                .context("mqtt_light_command: state.device_set_brightness")?;
            power_on = false;
        }

        if let Some(effect) = &command.effect {
            state
                .device_set_scene(&device, effect)
                .await
                .context("mqtt_light_command: state.device_set_scene")?;
            // It doesn't make sense to vary color properties
            // at the same time as the scene properties, so
            // ignore those.
            // Brightness, set above, is ok.
            return Ok(());
        }

        if let Some(color) = &command.color {
            state
                .device_set_color_rgb(&device, color.r, color.g, color.b)
                .await
                .context("mqtt_light_command: state.device_set_color_rgb")?;
            power_on = false;
        }
        if let Some(color_temp) = command.color_temp {
            state
                .device_set_color_temperature(&device, mired_to_kelvin(color_temp))
                .await
                .context("mqtt_light_command: state.device_set_color_temperature")?;
            power_on = false;
        }

        if power_on {
            if is_light {
                state
                    .device_light_power_on(&device, true)
                    .await
                    .context("mqtt_light_command: state.device_power_on")?;
            } else if command.brightness.is_none() {
                // The device is not primarily a light and we don't have
                // a guaranteed way to power it on without setting the
                // brightness to something, and we know we didn't set
                // the brightness just now, so let's turn it on 100%
                state
                    .device_set_brightness(&device, 100)
                    .await
                    .context("mqtt_light_command: state.device_set_brightness")?;
            }
        }
    }

    Ok(())
}

#[derive(Deserialize)]
struct IdAndSeg {
    id: String,
    segment: String,
}

async fn mqtt_light_segment_command(
    Payload(payload): Payload<String>,
    Params(IdAndSeg { id, segment }): Params<IdAndSeg>,
    State(state): State<StateHandle>,
) -> anyhow::Result<()> {
    let device = state.resolve_device_for_control(&id).await?;
    let segment: u32 = segment.parse()?;

    let command: HassLightCommand = from_json(&payload)?;
    log::info!("Command for {device} segment {segment}: {payload}");

    if let Some(client) = state.get_platform_client().await {
        let info = device
            .http_device_info
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("HTTP device info is missing"))?;

        log::info!("Using Platform API to control {device} segment");

        if let Some(brightness) = command.brightness {
            client
                .set_segment_brightness(info, segment, brightness)
                .await?;
        } else if command.state == "OFF" {
            // Do nothing here. We used to set brightness to zero,
            // but it is problematic:
            // * Some devices don't have a 0
            // * Setting it to 0 will power up the rest of the device,
            //   so if HASS is turning off all lights in an area, the
            //   effect is that they will turn off and then immediate
            //   on again when there are segments involved
            // client.set_segment_brightness(&info, segment, 0).await?;
        }
        if let Some(color) = &command.color {
            client
                .set_segment_rgb(info, segment, color.r, color.g, color.b)
                .await?;
        }
    } else {
        anyhow::bail!("set segments for {device}: Platform API is not available");
    }

    Ok(())
}

async fn mqtt_purge_caches(State(state): State<StateHandle>) -> anyhow::Result<()> {
    log::info!("mqtt_purge_caches");
    crate::cache::purge_cache()?;
    state
        .get_hass_client()
        .await
        .expect("have hass client")
        .register_with_hass(&state)
        .await
        .context("register_with_hass")
}

async fn mqtt_oneclick(
    Payload(name): Payload<String>,
    State(state): State<StateHandle>,
) -> anyhow::Result<()> {
    log::info!("mqtt_oneclick: {name}");

    let undoc = state
        .get_undoc_client()
        .await
        .ok_or_else(|| anyhow::anyhow!("Undoc API client is not available"))?;
    let items = undoc.parse_one_clicks().await?;
    let item = items
        .iter()
        .find(|item| item.name == name)
        .ok_or_else(|| anyhow::anyhow!("didn't find item {name}"))?;

    let iot = state
        .get_iot_client()
        .await
        .ok_or_else(|| anyhow::anyhow!("AWS IoT client is not available"))?;

    iot.activate_one_click(item).await
}

#[derive(Deserialize)]
struct IdAndInst {
    id: String,
    instance: String,
}

async fn mqtt_switch_command(
    Payload(command): Payload<String>,
    Params(IdAndInst { id, instance }): Params<IdAndInst>,
    State(state): State<StateHandle>,
) -> anyhow::Result<()> {
    log::info!("{instance} for {id}: {command}");
    let device = state.resolve_device_for_control(&id).await?;

    let on = match command.as_str() {
        "ON" | "on" => true,
        "OFF" | "off" => false,
        _ => anyhow::bail!("invalid {command} for {id}"),
    };

    if instance == "powerSwitch" {
        state.device_power_on(&device, on).await?;
    } else if let Some(client) = state.get_platform_client().await {
        if let Some(http_dev) = &device.http_device_info {
            client.set_toggle_state(http_dev, &instance, on).await?;
        } else {
            anyhow::bail!("No platform state available to set {id} {instance} to {on}");
        }
    } else {
        anyhow::bail!("Don't know how to {command} for {id} {instance}!");
    }

    Ok(())
}

pub fn mired_to_kelvin(mired: u32) -> u32 {
    if mired == 0 {
        0
    } else {
        1000000 / mired
    }
}

pub fn kelvin_to_mired(kelvin: u32) -> u32 {
    if kelvin == 0 {
        0
    } else {
        1000000 / kelvin
    }
}

/// HASS is advising us that its status has changed
async fn mqtt_homeassitant_status(
    Payload(status): Payload<String>,
    State(state): State<StateHandle>,
) -> anyhow::Result<()> {
    let client = state
        .get_hass_client()
        .await
        .expect("hass client to be present");

    log::info!("Home Assistant status changed: {status}, waiting {HASS_REGISTER_DELAY:?} before re-registering entities");
    tokio::time::sleep(HASS_REGISTER_DELAY).await;

    client.register_with_hass(&state).await?;

    Ok(())
}

async fn run_mqtt_loop(
    state: StateHandle,
    subscriber: Receiver<Event>,
    client: Client,
) -> anyhow::Result<()> {
    // Give LAN disco a chance to get current state before
    // we register with hass
    tokio::time::sleep(tokio::time::Duration::from_secs(5)).await;

    async fn rebuild_router(
        client: &Client,
        state: &StateHandle,
    ) -> anyhow::Result<Arc<MqttRouter<StateHandle>>> {
        let disco_prefix = state.get_hass_disco_prefix().await;
        let mut router: MqttRouter<StateHandle> = MqttRouter::new(client.clone());

        router
            .route(format!("{disco_prefix}/status"), mqtt_homeassitant_status)
            .await?;

        router
            .route("gv2mqtt/light/:id/command", mqtt_light_command)
            .await?;
        router
            .route(
                "gv2mqtt/light/:id/command/:segment",
                mqtt_light_segment_command,
            )
            .await?;
        router
            .route("gv2mqtt/switch/:id/command/:instance", mqtt_switch_command)
            .await?;

        router.route(oneclick_topic(), mqtt_oneclick).await?;
        router.route(purge_cache_topic(), mqtt_purge_caches).await?;
        router
            .route(
                "gv2mqtt/:id/request-platform-data",
                mqtt_request_platform_data,
            )
            .await?;
        router
            .route(
                "gv2mqtt/number/:id/command/:mode_name/:work_mode",
                mqtt_number_command,
            )
            .await?;
        router
            .route("gv2mqtt/humidifier/:id/set-mode", mqtt_device_set_work_mode)
            .await?;
        router
            .route("gv2mqtt/:id/set-work-mode", mqtt_device_set_work_mode)
            .await?;
        router
            .route(
                "gv2mqtt/humidifier/:id/set-target",
                mqtt_humidifier_set_target,
            )
            .await?;
        router
            .route(
                "gv2mqtt/:id/set-temperature/:instance/:units",
                mqtt_set_temperature,
            )
            .await?;
        router
            .route("gv2mqtt/:id/set-mode-scene", mqtt_set_mode_scene)
            .await?;

        tokio::time::sleep(HASS_REGISTER_DELAY).await;
        state
            .get_hass_client()
            .await
            .expect("have hass client")
            .register_with_hass(state)
            .await
            .context("register_with_hass")?;

        Ok(Arc::new(router))
    }

    let mut router = rebuild_router(&client, &state).await?;
    let mut need_rebuild = false;

    while let Ok(event) = subscriber.recv().await {
        match event {
            Event::Message(msg) => {
                let router = router.clone();
                let state = state.clone();
                tokio::spawn(async move {
                    if let Err(err) = router.dispatch(msg.clone(), state.clone()).await {
                        log::error!("While dispatching {msg:?}: {err:#}");
                    }
                });
            }
            Event::Disconnected(reason) => {
                log::warn!("MQTT disconnected with reason={reason}");
                need_rebuild = true;
            }
            Event::Connected(status) => {
                log::info!("MQTT connected with status={status}");
                if need_rebuild {
                    router = rebuild_router(&client, &state).await?;
                }
            }
        }
    }

    log::info!("subscriber.recv loop terminated");

    Ok(())
}

pub async fn spawn_hass_integration(
    state: StateHandle,
    args: &HassArguments,
) -> anyhow::Result<()> {
    let client = Client::with_id(
        &format!("govee2mqtt/{}", uuid::Uuid::new_v4().simple()),
        true,
    )?;

    state.set_temperature_scale(args.temperature_scale()?).await;

    let mqtt_host = args.mqtt_host()?;
    let mqtt_username = args.mqtt_username()?;
    let mqtt_password = args.mqtt_password()?;
    let mqtt_port = args.mqtt_port()?;

    client.set_last_will(availability_topic(), "offline", QoS::AtMostOnce, false)?;

    if mqtt_username.is_some() != mqtt_password.is_some() {
        log::error!(
            "MQTT username and password either both need to be set, or both need to be unset"
        );
    }
    client.set_username_and_password(mqtt_username.as_deref(), mqtt_password.as_deref())?;

    let mut connected = false;
    for _ in 0..30 {
        log::info!("Attempting connection to mqtt broker {mqtt_host}:{mqtt_port}...");
        match client
            .connect(
                &mqtt_host,
                mqtt_port.into(),
                Duration::from_secs(120),
                args.mqtt_bind_address.as_deref(),
            )
            .await
        {
            Ok(status) => {
                log::info!("Connected to mqtt broker {mqtt_host}:{mqtt_port}, status={status}");
                connected = true;
                break;
            }
            Err(err) => {
                log::error!("Failed to connect to mqtt broker {mqtt_host}:{mqtt_port}: {err:#}");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    }

    anyhow::ensure!(
        connected,
        "Failed to connect to mqtt broker after several attempts"
    );

    let subscriber = client.subscriber().expect("to own the subscriber");

    state
        .set_hass_client(HassClient {
            client: client.clone(),
        })
        .await;

    let disco_prefix = args.hass_discovery_prefix.clone();
    state.set_hass_disco_prefix(disco_prefix).await;

    tokio::spawn(async move {
        let res = run_mqtt_loop(state, subscriber, client).await;
        if let Err(err) = res {
            log::error!("run_mqtt_loop: {err:#}");
            log::error!("FATAL: hass integration will not function.");
            log::error!("Pausing for 30 seconds before terminating.");
            tokio::time::sleep(tokio::time::Duration::from_secs(30)).await;
            std::process::exit(1);
        } else {
            log::info!("run_mqtt_loop exited. We should do something to shutdown gracefully here");
            std::process::exit(0);
        }
    });

    Ok(())
}

pub fn camel_case_to_space_separated(camel: &str) -> String {
    let mut chars = camel.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut result = first.to_ascii_uppercase().to_string();
    for c in chars {
        if c.is_uppercase() {
            result.push(' ');
        }
        result.push(c);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_camel_case_to_space_separated() {
        assert_eq!(camel_case_to_space_separated("powerSwitch"), "Power Switch");
        assert_eq!(
            camel_case_to_space_separated("oscillationToggle"),
            "Oscillation Toggle"
        );
    }

    #[test]
    fn test_camel_case_chinese_no_panic() {
        assert_eq!(
            camel_case_to_space_separated("用于三灯头中的第二个"),
            "用于三灯头中的第二个"
        );
    }

    #[test]
    fn test_camel_case_empty() {
        assert_eq!(camel_case_to_space_separated(""), "");
    }

    #[test]
    fn test_camel_case_emoji() {
        assert_eq!(camel_case_to_space_separated("🔥lightMode"), "🔥light Mode");
    }

    #[test]
    fn transition_seconds_are_clamped() {
        assert_eq!(clamp_transition_seconds(3.0), 3.0);
        assert_eq!(clamp_transition_seconds(-10.0), 0.0);
        assert_eq!(clamp_transition_seconds(100000.0), 3600.0);
        assert_eq!(clamp_transition_seconds(f64::NAN), 0.0);
        assert_eq!(clamp_transition_seconds(f64::INFINITY), 0.0);
    }

    #[test]
    fn transition_plan_hits_step_targets() {
        // A 15s transition gets one step per second, 15 steps total
        let (steps, interval) = transition_plan(Duration::from_secs(15));
        assert_eq!(steps, 15);
        assert_eq!(interval, Duration::from_secs(1));

        // A very long transition is capped at the max step count
        let (steps, interval) = transition_plan(Duration::from_secs(3600));
        assert_eq!(steps, TRANSITION_MAX_STEPS);
        assert_eq!(interval, Duration::from_secs(180));

        // A short transition still respects the minimum interval:
        // 3 seconds yields 3 one-second steps, not 10 sub-second ones
        let (steps, interval) = transition_plan(Duration::from_secs(3));
        assert_eq!(steps, 3);
        assert_eq!(interval, Duration::from_secs(1));

        // Anything shorter than one step degrades to a single final set,
        // which is not made to wait
        let plan = transition_plan(Duration::from_millis(500));
        assert_eq!(plan, (1, Duration::ZERO));
        let (steps, interval) = transition_plan(Duration::ZERO);
        assert_eq!((steps, interval), (1, Duration::ZERO));
    }

    #[test]
    fn ramp_values_endpoints_and_monotonicity() {
        let up = ramp_values(10, 100, 10);
        assert_eq!(up.first(), Some(&19));
        assert_eq!(up.last(), Some(&100));
        assert!(up.windows(2).all(|w| w[0] < w[1]));

        let down = ramp_values(100, 10, 10);
        assert_eq!(down.last(), Some(&10));
        assert!(down.windows(2).all(|w| w[0] > w[1]));

        // No-op ramps and degenerate step counts still land exactly on target
        assert_eq!(ramp_values(50, 50, 10), vec![50]);
        assert_eq!(ramp_values(0, 100, 0), vec![100]);

        // When rounding collapses steps for a tiny range we never emit
        // the same value twice in a row, and we always finish on target
        let small = ramp_values(10, 12, 20);
        assert_eq!(small.last(), Some(&12));
        assert!(small.windows(2).all(|w| w[0] != w[1]));
    }
}
