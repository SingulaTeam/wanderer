// What is drawn over the camera while a QR code is read: a frame to aim
// with, and a way out. The rest of the app is hidden, so the camera shows.
import { createPortal } from 'react-dom';
import { useI18n } from '../i18n';

export function ScanOverlay({ onCancel }: { onCancel: () => void }) {
	const { t } = useI18n();
	return createPortal(
		<div className="scan-overlay fixed inset-0 z-50 flex flex-col items-center justify-between px-5 pb-[max(1.75rem,env(safe-area-inset-bottom))] pt-[max(2.5rem,env(safe-area-inset-top))] text-fg">
			<p className="rounded-full bg-black/60 px-4 py-2 text-center text-sm">{t.scanHint}</p>
			<div
				aria-hidden="true"
				className="h-[min(72vw,280px)] w-[min(72vw,280px)] rounded-[28px] border-2 border-brand shadow-[0_0_0_100vmax_rgba(0,0,0,0.55)]"
			/>
			<button
				type="button"
				onClick={onCancel}
				className="relative min-h-[52px] w-full max-w-md rounded-full border border-white/25 bg-black/60 text-[15px] font-medium"
			>
				{t.cancel}
			</button>
		</div>,
		document.body,
	);
}
