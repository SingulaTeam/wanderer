// What a connection under way is waiting for, in place of the home screen's
// title: the step in words, and how far along it is.
import { useI18n } from '../i18n';
import type { Step } from '../lib/core';

/** The steps to the first hop: a node chosen, its session, a way to it, the check. Each later hop is one more. */
const FIRST_HOP = 4;

export function Progress({
	step,
	hops,
	note,
	holding,
}: {
	/** Null while waiting to try again. */
	step: Step | null;
	/** How many hops the route asked for has. */
	hops: number;
	note: string;
	holding: boolean;
}) {
	const { t } = useI18n();
	const total = FIRST_HOP - 1 + (step && 'hops' in step ? step.hops : hops);
	const now = step ? place(step) : 0;
	const lit = holding ? 'bg-hold' : 'bg-brand';
	return (
		// Of one height whatever the words, or the orbits would jump with each step.
		<div className="mx-auto flex w-full max-w-[300px] flex-col gap-2.5">
			<h1 aria-live="polite" className="flex min-h-[50px] items-center justify-center text-balance break-words text-lg font-semibold leading-snug tracking-tight">
				{step ? words(step, t.step) : t.step.waiting}
			</h1>
			<div aria-hidden="true" className="flex justify-center gap-1.5">
				{Array.from({ length: total }, (_, i) => (
					<span
						key={i}
						className={`h-1 w-9 rounded-full transition-colors duration-300 ${
							i < now - 1 ? lit : i === now - 1 ? `${lit} animate-pulse` : 'bg-white/10'
						}`}
					/>
				))}
			</div>
			<p className="min-h-[50px] break-words text-xs leading-snug text-muted">{note}</p>
		</div>
	);
}

/** Which step it is, counting from 1. */
function place(step: Step): number {
	switch (step.at) {
		case 'preparing':
		case 'choosing':
			return 1;
		case 'opening':
			return step.hop === 1 ? 2 : FIRST_HOP - 1 + step.hop;
		case 'trying':
			return 3;
		case 'checking':
			return FIRST_HOP - 1 + step.hop;
	}
}

function words(step: Step, t: ReturnType<typeof useI18n>['t']['step']): string {
	switch (step.at) {
		case 'opening':
			return t.opening(step.node, step.hop, step.hops);
		case 'trying':
			return t.trying(step.node, step.way, step.ways);
		case 'checking':
			return t.checking(step.hop, step.hops);
		default:
			return t[step.at];
	}
}
