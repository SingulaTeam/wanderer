// What is shown while the app starts: nothing can be pressed before the app
// knows what there is to press.
import { useEffect, useState } from 'react';
import { useI18n } from '../i18n';
import { WindowControls } from './WindowControls';

/** What the app is waiting for. */
export type Step = 'signIn' | 'network' | 'account' | 'locations';

const SLOW_AFTER_MS = 10_000;

export function Splash({ step }: { step: Step }) {
	const { t } = useI18n();
	const [slow, setSlow] = useState(false);
	useEffect(() => {
		const timer = setTimeout(() => setSlow(true), SLOW_AFTER_MS);
		return () => clearTimeout(timer);
	}, []);
	return (
		<div className="fixed inset-0 z-30 overflow-hidden bg-bg">
			<div data-tauri-drag-region className="absolute inset-x-0 top-0 z-10 flex h-14 items-center justify-end px-4">
				<WindowControls />
			</div>
			<div aria-hidden="true" className="absolute left-1/2 top-1/2 h-[260px] w-[260px] -translate-x-1/2 -translate-y-1/2 rounded-full bg-brand/15 blur-[90px]" />
			<div aria-hidden="true" className="absolute left-1/2 top-1/2 h-[180px] w-[180px] -translate-x-1/2 -translate-y-1/2">
				<div className="absolute inset-0 rounded-full border border-dashed border-white/[0.12]" />
				<div className="absolute inset-0 animate-orbit-fast">
					<span className="absolute left-1/2 top-[-4px] h-2 w-2 -translate-x-1/2 rounded-full bg-brand-soft" />
				</div>
			</div>
			{/* Where index.html has it, so it stays still as the app takes over. */}
			<img src="/wanderer-logo.png" alt="Wanderer" width={900} height={500} className="absolute left-1/2 top-1/2 h-14 w-auto max-w-none -translate-x-1/2 -translate-y-1/2" />
			<div role="status" className="absolute inset-x-0 top-[calc(50%+116px)] flex flex-col items-center gap-2 px-8 text-center">
				<p className="text-[15px]">{t.loading[step]}</p>
				{slow && <p className="max-w-[300px] animate-fade text-[13px] leading-snug text-muted">{t.loadingSlow}</p>}
			</div>
		</div>
	);
}
