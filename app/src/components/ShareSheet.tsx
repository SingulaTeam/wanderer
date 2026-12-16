// The running connection as a QR code and a link, for another device.
import { useEffect, useState } from 'react';
import { useI18n } from '../i18n';
import { core, type SharedLink } from '../lib/core';
import { Sheet } from './Sheet';

export function ShareSheet({ onClose }: { onClose: () => void }) {
	const { t } = useI18n();
	const [shared, setShared] = useState<SharedLink | null>(null);
	const [copied, setCopied] = useState(false);

	useEffect(() => {
		core.share().then(setShared).catch(console.error);
	}, []);

	const copy = () => {
		if (!shared) return;
		navigator.clipboard
			.writeText(shared.link)
			.then(() => {
				setCopied(true);
				setTimeout(() => setCopied(false), 1500);
			})
			.catch(console.error);
	};

	return (
		<Sheet title={t.shareTitle} onClose={onClose}>
			<div className="flex flex-col gap-3 pt-1">
				{shared && (
					// Drawn by the core from the link alone: an SVG with nothing else in it.
					<div
						className="mx-auto w-full max-w-[260px] rounded-2xl bg-white p-2 [&>svg]:h-auto [&>svg]:w-full"
						dangerouslySetInnerHTML={{ __html: shared.qr }}
					/>
				)}
				<p className="text-[13px] leading-snug text-muted">{t.shareHint}</p>
				{shared && (
					<p className="select-all break-all rounded-2xl bg-bg p-3 font-mono text-[11px] leading-relaxed text-muted">{shared.link}</p>
				)}
				<button
					type="button"
					onClick={copy}
					disabled={!shared}
					className="h-12 w-full rounded-full border border-white/[0.12] text-[15px] font-medium hover:bg-white/[0.04] disabled:opacity-40"
				>
					{copied ? t.copied : t.copyLink}
				</button>
			</div>
		</Sheet>
	);
}
