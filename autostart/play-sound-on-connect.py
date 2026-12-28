#!/usr/bin/env -S uv run --script
#
# /// script
# requires-python = ">=3.12"
# dependencies = ["playsound3", "pyudev"]
# ///

import logging
import pathlib
import subprocess
import sys

import pyudev
from playsound3 import playsound

# Configure logging as required
logging.basicConfig(
    level=logging.INFO,
    format="%(asctime)s - %(levelname)s - %(message)s",
    stream=sys.stdout,
)
logger = logging.getLogger(__name__)

CONNECTED_SOUND_FILE_PATH = pathlib.Path(__file__).parent.resolve() / "connected.mp3"
DISCONNECTED_SOUND_FILE_PATH = (
    pathlib.Path(__file__).parent.resolve() / "disconnected.mp3"
)

_pending_procs: list[subprocess.Popen] = []


def _reap_finished_procs() -> None:
    _pending_procs[:] = [p for p in _pending_procs if p.poll() is None]


def play_connected_sound() -> None:
    try:
        playsound(CONNECTED_SOUND_FILE_PATH, block=False, backend="ffplay")
    except Exception:
        logger.exception("Failed to play connected sound")


def play_disconnected_sound() -> None:
    try:
        playsound(DISCONNECTED_SOUND_FILE_PATH, block=False, backend="ffplay")
    except Exception:
        logger.exception("Failed to play disconnected sound")


def remap_keyboard() -> None:
    _reap_finished_procs()
    for cmd in (
        [
            "conf",
            "input",
            "keyboard",
            "options",
            "set",
            "caps:swapescape",
            "altwin:swap_lalt_lwin",
        ],
        ["conf", "input", "keyboard", "repeat", "set", "150", "40"],
    ):
        try:
            _pending_procs.append(subprocess.Popen(cmd))
        except OSError:
            logger.exception("Failed to run %s", " ".join(cmd))


def is_keyboard_input_device(device: pyudev.Device) -> bool:
    return (
        device.get("ID_INPUT_KEYBOARD") == "1"
        and device.sys_name.startswith("event")
    )


def handle_device_event(device: pyudev.Device) -> None:
    action = device.action
    subsystem = device.subsystem

    if subsystem == "usb":
        # Focus on the main USB device event ('usb_device') as a proxy for physical plug/unplug.
        if device.get("DEVTYPE") == "usb_device":
            vendor_id = device.get("ID_VENDOR_ID", "N/A")
            product_id = device.get("ID_MODEL_ID", "N/A")
            device_info = f"{device.device_path} (VID: {vendor_id}, PID: {product_id})"

            if action == "add":
                logger.info(f"USB DEVICE CONNECTED: {device_info}")
                play_connected_sound()
            elif action == "remove":
                logger.info(f"USB DEVICE DISCONNECTED: {device_info}")
                play_disconnected_sound()

    elif subsystem == "bluetooth":
        device_name = device.get(
            "ID_NAME", device.get("ID_BLUETOOTH_NAME", "Unknown Bluetooth Device")
        )

        if action == "add":
            logger.info(f"BLUETOOTH DEVICE DETECTED/READY: {device_name}")
            play_connected_sound()
        elif action == "remove":
            logger.info(f"BLUETOOTH DEVICE REMOVED/LOST: {device_name}")
            play_disconnected_sound()
        elif action == "change":
            logger.debug(f"BLUETOOTH DEVICE CHANGED: {device_name} (Action: {action})")

    elif subsystem == "input":
        if action == "add" and is_keyboard_input_device(device):
            logger.info(f"KEYBOARD INPUT ADDED: {device.device_path}; remapping keys")
            remap_keyboard()


def monitor_devices() -> None:
    """
    Monitors for device connect/disconnect events for USB, Bluetooth, and keyboard input
    subsystems using pyudev.
    """
    context = pyudev.Context()
    monitor = pyudev.Monitor.from_netlink(context)

    monitor.filter_by(subsystem="usb")
    monitor.filter_by(subsystem="bluetooth")
    monitor.filter_by(subsystem="input")

    logger.info("Listening for USB, Bluetooth, and keyboard input events...")

    for device in iter(monitor.poll, None):
        try:
            handle_device_event(device)
        except Exception:
            logger.exception("Error handling udev event for %s", getattr(device, "device_path", "unknown"))


if __name__ == "__main__":
    try:
        monitor_devices()
    except KeyboardInterrupt:
        logger.info("Monitoring stopped by user.")
    except Exception:
        logger.exception("Fatal error in device monitor")
        sys.exit(1)
