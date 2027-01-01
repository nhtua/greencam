---
type: process
summary: User manual explaining how to connect an Android phone or iPhone as a camera source in GreenCam using native OS webcam modes, with standard setup flows and troubleshooting
status: drafting
date: 2027-01-01
---

# How to Use Your Phone as a Webcam in GreenCam

GreenCam reads standard system camera devices through each operating system's native capture framework (V4L2 on Linux, AVFoundation on macOS, Media Foundation on Windows). You can use a smartphone as a GreenCam camera input today with **no companion app** wherever the phone and desktop OS support native webcam modes.

## Compatibility Matrix

| Phone | Desktop OS | Connection | Native Support in GreenCam |
| :--- | :--- | :--- | :--- |
| **Android 14 QPR1+** (Pixel 6+ & AOSP UVC devices) | Linux, macOS, Windows | USB cable | **Supported** (standard USB Video Class / UVC) |
| **Android ≤13** or OEMs without `DeviceAsWebcam` (most Samsung Galaxy models) | Linux, macOS, Windows | USB cable | **Not supported natively** (no UVC webcam mode in OS) |
| **iPhone (iOS 16+)** | **macOS 13+** | Wi-Fi or USB cable | **Supported** (Apple Continuity Camera) |
| **iPhone** | **Windows, Linux** | USB cable | **Not supported natively** (iOS does not expose UVC) |

---

## Android: Standard Flow (USB Webcam Mode)

Starting with **Android 14 QPR1**, Google added a built-in `DeviceAsWebcam` service that turns compatible phones into a standard plug-and-play USB Video Class (UVC) webcam.

### Requirements

- A supported Android phone running **Android 14 QPR1 or newer** (Google Pixel 6 and newer, plus select OEM devices that ship AOSP UVC gadget support).
- A **data-capable USB cable** (charge-only cables cannot carry video or open USB Preferences).
- A direct USB port on the PC (avoid unpowered or heavily loaded USB hubs).

### Step-by-Step Setup

1. **Unlock the phone** before plugging in the cable.
2. **Connect the phone to your PC** with a data-capable USB cable.
3. **Open USB Preferences while connected:** swipe down from the top of the phone screen to open the notification shade and tap **Charging this device via USB** (or **USB file transfer turned on**). Tap again if the notification is collapsed.
4. Under **Use USB for**, select **Webcam**.
5. Wait 1–2 seconds for the phone to re-enumerate as a USB webcam (`Android Webcam`).
6. *(Optional)* Tap the **Device as Webcam** notification on the phone to:
   - Switch between the front and rear lenses,
   - Adjust digital zoom or tap to focus,
   - Toggle **HQ** (High Quality Mode, available on **Android 15+**) for sharper video at the cost of higher heat/battery draw.
7. Open GreenCam (or refresh/reopen the camera selector) and pick the **Android Webcam** entry in the camera source dropdown.

> Note: Android resets the USB mode back to charging/MTP whenever the cable is unplugged. Repeat steps 3–4 each session.

### Platform Notes (Android)

- **Linux:** The kernel `uvcvideo` driver automatically creates a `/dev/video*` capture node. To verify the node exists:
  ```sh
  for d in /sys/class/video4linux/video*; do echo "$d: $(cat "$d/name")"; done
  ```
- **Windows:** Windows Media Foundation detects the UVC camera automatically with no extra driver.
- **macOS:** AVFoundation detects the UVC camera as an external camera. If a USB 3.0 cable causes disconnects or blank frames on macOS, try a USB 2.0 cable or USB 2.0 port.

### Troubleshooting (Android)

#### All options in "USB Preferences" are greyed out / disabled

1. **Keep the cable plugged in.** Android disables every option in **Settings → Connected devices → USB (USB Preferences)** whenever no USB host is actively connected.
2. **Unlock before plugging in.** Newer Android security settings (including Advanced Protection and GrapheneOS USB restrictions) block USB data lines if the cable is inserted while locked. Unplug, unlock the phone, then reconnect.
3. **Bypass USB hubs and test another cable.** Daisy-chained or bus-powered USB hubs, loose cables, charge-only cables, or pocket lint inside the phone's USB-C port can leave charging active while dropping the USB data link.
4. **Reset Default USB Configuration:**
   - Enable Developer options: **Settings → About phone → tap Build number 7 times** and enter your lock screen PIN.
   - Open **Settings → System → Developer options → Default USB configuration**.
   - Select **Webcam** if listed, or switch from **File Transfer** back to **No data transfer**, then unplug and reconnect.
5. **Force UVC mode via `adb` (workaround for OS beta/preview UI bugs — Pixel / AOSP UVC-capable devices only):**
   - Enable **Settings → System → Developer options → USB debugging** and approve the RSA prompt on the phone.
   - Run on the PC:
     ```sh
     adb shell svc usb setFunctions uvc
     ```
   - To return to normal file transfer later, unplug the cable or run `adb shell svc usb setFunctions mtp`. (Devices without the kernel `DeviceAsWebcam` / `CONFIG_USB_CONFIGFS_F_UVC` gadget driver—such as most Samsung One UI builds—will ignore or reject `uvc`.)

#### "Webcam" is not listed under "Use USB for"

- Your phone is running Android ≤13, or the manufacturer (commonly Samsung One UI) did not include the AOSP UVC gadget driver.
- On **Linux**, GreenCam intentionally excludes `v4l2 loopback` capture nodes to prevent virtual-camera feedback loops, so third-party tools that relay phone video through `v4l2loopback` cannot be selected as GreenCam camera inputs.

---

## iPhone: Standard Flow (Apple Continuity Camera on macOS)

Apple does not implement the open USB Video Class (UVC) standard on iOS. Instead, iPhone integrates natively with **macOS** via **Continuity Camera**, which GreenCam enumerates automatically.

### Requirements

- **iPhone** running **iOS 16 or newer** (iPhone XR or later).
- **Mac** running **macOS Ventura (13) or newer**.
- Both devices signed into the **same Apple Account** with two-factor authentication enabled.
- **Wi-Fi and Bluetooth turned on** on both devices, with **Handoff** enabled and **Personal Hotspot** / **Sidecar** inactive (both block Continuity Camera).
- On the iPhone, **Settings → General → AirPlay & Continuity → Continuity Camera** turned **On** (enabled by default).

### Step-by-Step Setup (macOS)

1. **Position the iPhone near your Mac** (ideally on a mount or stand in landscape orientation).
   - **Wireless:** Works automatically over peer-to-peer Wi-Fi when nearby.
   - **Wired (recommended for long calls):** Connect the iPhone to the Mac with a USB cable for lower latency, stable bandwidth, and continuous charging.
2. **Lock the iPhone screen** (locked, stationary, and landscape is Apple's recommended trigger for automatic Continuity Camera activation).
3. Open **GreenCam** on macOS and select your iPhone from the camera source dropdown.
4. The iPhone chimes and switches to the Continuity Camera screen with **Pause** and **Disconnect** controls.
5. *(Optional)* Open macOS **Control Center → Video Effects** while streaming to toggle Apple's built-in **Center Stage**, **Portrait**, or **Studio Light** before frames enter GreenCam.

### Troubleshooting (iPhone on macOS)

- **iPhone does not appear in GreenCam's camera list:**
  - Confirm both devices use the same Apple Account, have Wi-Fi + Bluetooth + **Handoff** enabled, and are not sharing **Personal Hotspot** or running **Sidecar**.
  - Unlock the iPhone, then lock it again while keeping it stationary near the Mac.
  - Connect the iPhone directly to the Mac with a USB cable and tap **Trust This Computer** if prompted.
- **Camera disconnects mid-session (`DeviceLost`):**
  - Picking up or unlocking the iPhone pauses or disconnects Continuity Camera. Re-lock the iPhone in place (or keep it plugged in via USB) and re-select it in GreenCam.

### iPhone on Windows and Linux

- Plugging an iPhone into a **Windows** or **Linux** PC via USB will **not** create a native system webcam device, because iOS does not expose UVC.
- On **Windows**, a third-party phone-webcam app that registers a standard Windows camera driver can serve as an intermediate input source for GreenCam.
- On **Linux**, GreenCam's self-capture loopback filter excludes `v4l2 loopback` nodes, so `v4l2loopback`-based phone bridges are not selectable as GreenCam inputs.

---

## General Tips & Limitations

- **Audio:** Native Android UVC Webcam mode streams **video only**. Use a dedicated PC or USB microphone for audio in conferencing apps.
- **Resolution and frame rate:** Android UVC typically streams at **720p or 1080p at 30 fps (MJPEG)** to stay within USB 2.0 bandwidth and thermal limits; see [GreenCam Architecture Design Document §5](../greencam_architecture_design_document.md) for how GreenCam budgets compressed 30 Hz inputs.
- **Heat and power:** Long 1080p video sessions warm up smartphone sensors. Use a wired USB connection whenever possible (both Android UVC and wired iPhone Continuity Camera charge the phone while streaming) and avoid direct sunlight or thick insulating cases.
