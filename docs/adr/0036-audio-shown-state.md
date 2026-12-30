# 0036. The shown device state follows what Toolcrab asked for

- Status: Accepted
- Date: 2026-12-28

## Context

The mixer shows the mute, volume and balance of the devices. A watcher thread reads them and sends
snapshots, while changes are applied on the controller thread. So a snapshot or a read made before
a change can arrive after it and show the old state. The balance is not watched at all: it is
known only when it is read.

## Decision

- A mute or balance that Toolcrab sets is shown as soon as it is asked for. The controller writes
  the shown value again after the call to the system, in case an old snapshot or read overwrote it.
- For the balance that second write never goes over a newer set. `OutputBalance` counts the sets
  that were `asked` for and `applied`, and only the last one asked for is written.
- A read of the balance is shown only when no set is still on its way. The device has the old
  value until then.
- A change of the device volume also decides whether the mute must change. It compares with the
  mute Toolcrab sent last (`mute_sent`) and not only with the shown one, as a snapshot read before
  that mute landed can show the old state.
- The mixer has the balance read again each time it comes on screen.
- A master slider of a device whose volume is not known (it has no volume control, or it could not
  be read) stands at 0, disabled and without a percent, as when the mixer opens on such a device.
  The volume of the device before would look like the volume of this one.

## Consequences

- The slider and the mute button do not jump back for a moment after a click.
- A balance changed in another app while the mixer is open is not noticed at once.
- A new device value that is shown before it is applied needs the same second write.

## Code

- `toolcrab_audio/src/service/mod.rs`: `Shared::set_device_volume`, `OutputBalance`,
  `Controller::run` (`SetMute`, `SetBalance`), `Controller::read_balance`.
- `toolcrab_audio/src/ui/mod.rs`: `MixerSection::render`.
- `toolcrab_audio/src/ui/master.rs`: `MixerSection::sync_master_sliders`.
