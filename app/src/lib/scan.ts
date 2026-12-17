// Reading a shared connection's QR code with the phone's camera. A camera
// app only copies a `singula://` link, so the app reads it itself, with
// ML Kit: the camera's picture runs under the page, made see-through while
// the scanner is up.
import { cancel, checkPermissions, Format, openAppSettings, requestPermissions, scan } from '@tauri-apps/plugin-barcode-scanner';

/** Only the Android app has the scanner, and the paste button: a desktop pastes with a key. */
export const canScan = /android/i.test(navigator.userAgent);

/** Whether the camera may be used, asking the first time. */
export async function cameraAllowed(): Promise<boolean> {
	if ((await checkPermissions()) === 'granted') return true;
	return (await requestPermissions()) === 'granted';
}

export { openAppSettings };

/**
 * The first QR code the camera sees; null if cancelled. Android's back
 * button cancels it, as does `cancelScan`.
 */
export async function scanQr(): Promise<string | null> {
	const root = document.documentElement;
	root.classList.add('scanning');
	history.pushState({ scanning: true }, '');
	const onBack = () => {
		cancel().catch(() => undefined);
	};
	window.addEventListener('popstate', onBack);
	try {
		const found = await scan({ windowed: true, formats: [Format.QRCode] });
		return found.content;
	} catch {
		// Cancelled, or the camera went away.
		return null;
	} finally {
		window.removeEventListener('popstate', onBack);
		if (history.state?.scanning) history.back();
		root.classList.remove('scanning');
	}
}

export function cancelScan(): void {
	cancel().catch(() => undefined);
}
