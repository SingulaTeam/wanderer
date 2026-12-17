// Connecting through a connection someone else shared, by its link.
import { readText } from '@tauri-apps/plugin-clipboard-manager';
import { useState } from 'react';
import { useI18n } from '../i18n';
import { core } from '../lib/core';
import { problemOf, type Problem } from '../lib/problem';
import { cameraAllowed, canScan, cancelScan, openAppSettings, scanQr } from '../lib/scan';
import { ProblemText } from './ProblemText';
import { ScanOverlay } from './ScanOverlay';
import { Sheet } from './Sheet';

export function JoinSheet({ initial = '', onJoined, onClose }: { initial?: string; onJoined: () => void; onClose: () => void }) {
	const { t } = useI18n();
	const [link, setLink] = useState(initial);
	const [problem, setProblem] = useState<Problem | null>(null);
	const [busy, setBusy] = useState(false);
	const [scanning, setScanning] = useState(false);
	const [noCamera, setNoCamera] = useState(false);

	const join = (value = link) => {
		setBusy(true);
		setProblem(null);
		core
			.join(value)
			.then(onJoined)
			.catch((e) => setProblem(problemOf(e)))
			.finally(() => setBusy(false));
	};

	// A code read is connected to at once: reading it was the person's choice.
	const scan = async () => {
		setProblem(null);
		setNoCamera(false);
		if (!(await cameraAllowed().catch(() => false))) {
			setNoCamera(true);
			return;
		}
		setScanning(true);
		const read = await scanQr();
		setScanning(false);
		if (read) {
			setLink(read);
			join(read);
		}
	};

	const paste = () => {
		readText()
			.then((text) => setLink(text.trim()))
			.catch(() => undefined);
	};

	return (
		<Sheet title={t.joinTitle} onClose={onClose}>
			<div className="flex flex-col gap-3 pt-1">
				<p className="text-[13px] leading-snug text-muted">{t.joinHint}</p>
				{canScan && (
					<button
						type="button"
						onClick={scan}
						disabled={busy}
						className="inline-flex h-12 w-full items-center justify-center gap-2.5 rounded-full border border-white/[0.12] text-[15px] font-medium hover:bg-white/[0.04] disabled:opacity-40"
					>
						<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
							<path d="M4 8V5a1 1 0 0 1 1-1h3M16 4h3a1 1 0 0 1 1 1v3M20 16v3a1 1 0 0 1-1 1h-3M8 20H5a1 1 0 0 1-1-1v-3" />
							<path d="M8 12h8" />
						</svg>
						{t.scanQr}
					</button>
				)}
				{noCamera && (
					<p className="text-[13px] leading-snug text-red-400">
						{t.cameraDenied}{' '}
						<button type="button" onClick={() => openAppSettings().catch(() => undefined)} className="min-h-11 text-brand underline-offset-2 hover:underline">
							{t.openSettings}
						</button>
					</p>
				)}
				<div className="relative">
					<textarea
						value={link}
						onChange={(e) => setLink(e.target.value)}
						placeholder={t.joinPlaceholder}
						rows={4}
						spellCheck={false}
						autoCapitalize="off"
						autoCorrect="off"
						className={`w-full resize-none break-all rounded-2xl border border-line bg-bg p-3 font-mono text-[12px] leading-relaxed outline-none focus:border-white/25 ${canScan ? 'pb-12' : ''}`}
					/>
					{canScan && (
						<button
							type="button"
							onClick={paste}
							className="absolute bottom-1.5 right-1.5 min-h-11 rounded-full px-3 text-sm text-brand hover:text-brand-hover"
						>
							{t.paste}
						</button>
					)}
				</div>
				{problem && <ProblemText problem={problem} />}
				<button
					type="button"
					onClick={() => join()}
					disabled={busy || !link.trim()}
					className="h-12 w-full rounded-full bg-brand text-[15px] font-semibold text-black hover:bg-brand-hover disabled:opacity-40"
				>
					{t.joinButton}
				</button>
			</div>
			{scanning && <ScanOverlay onCancel={cancelScan} />}
		</Sheet>
	);
}
