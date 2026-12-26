// A newer version is out. One that can wait is a line that can be hidden
// until the next; one this version may not connect without stays.
import { useState } from 'react';
import { useI18n } from '../i18n';
import { core, type State, type Update } from '../lib/core';

const KEY = 'wanderer.updateHidden';

/** Whether `update` is to be shown, and hiding it until a later one. */
export function useUpdateHidden(update: Update | null): [boolean, () => void] {
	const [hidden, setHidden] = useState(() => localStorage.getItem(KEY));
	return [
		!!update && !update.required && hidden === update.version,
		() => {
			if (!update) return;
			localStorage.setItem(KEY, update.version);
			setHidden(update.version);
		},
	];
}

export function UpdateBanner({
	update,
	s,
	onHide,
}: {
	update: Update;
	/** Where the connection is. */
	s: State['state'];
	onHide: () => void;
}) {
	const { t } = useI18n();
	const open = () => core.openDownloads().catch(console.error);
	if (update.required)
		return (
			// One line, as high as the other notice, wherever the screen is
			// full: connected, or on a phone.
			<div role="alert" className="flex min-h-[46px] items-center rounded-[23px] border border-brand/45 bg-brand/[0.08] pl-4">
				<span className={`flex min-w-0 flex-1 flex-col gap-0.5 ${s === 'holding' ? 'py-2.5 pr-4' : ''}`}>
					<span className={`text-[14px] font-medium ${s !== 'connected' && s !== 'holding' ? '[@media(min-height:701px)]:pt-2' : ''}`}>{t.updateRequired}</span>
					{s === 'holding' ? (
						<span className="text-[13px] leading-snug text-muted">{t.updateBlocked}</span>
					) : (
						s !== 'connected' && (
							<span className="pb-2 text-[13px] leading-snug text-muted [@media(max-height:700px)]:hidden">{t.updateRequiredDetail}</span>
						)
					)}
				</span>
				{/* The kill switch holds: the browser would not open the page. */}
				{s !== 'holding' && (
					<button type="button" onClick={open} className="h-11 shrink-0 px-4 text-[14px] font-semibold text-brand hover:text-brand-hover">
						{t.update}
					</button>
				)}
			</div>
		);
	return (
		<div role="status" className="flex items-center rounded-full border border-line bg-card pl-3.5">
			<span className="min-w-0 flex-1 truncate text-[13px] text-muted">{t.updateAvailable(update.version)}</span>
			<button type="button" onClick={open} className="h-11 shrink-0 px-2 text-[13px] font-medium text-brand hover:text-brand-hover">
				{t.update}
			</button>
			<button type="button" aria-label={t.dismiss} onClick={onHide} className="flex h-11 w-11 shrink-0 items-center justify-center rounded-full text-muted hover:text-fg">
				<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" aria-hidden="true">
					<path d="M6 6l12 12M18 6L6 18" />
				</svg>
			</button>
		</div>
	);
}
