// Connecting through a connection someone else shared, by its link.
import { useState } from 'react';
import { useI18n } from '../i18n';
import { core } from '../lib/core';
import { problemOf, type Problem } from '../lib/problem';
import { ProblemText } from './ProblemText';
import { Sheet } from './Sheet';

export function JoinSheet({ initial = '', onJoined, onClose }: { initial?: string; onJoined: () => void; onClose: () => void }) {
	const { t } = useI18n();
	const [link, setLink] = useState(initial);
	const [problem, setProblem] = useState<Problem | null>(null);
	const [busy, setBusy] = useState(false);

	const join = () => {
		setBusy(true);
		setProblem(null);
		core
			.join(link)
			.then(onJoined)
			.catch((e) => setProblem(problemOf(e)))
			.finally(() => setBusy(false));
	};

	return (
		<Sheet title={t.joinTitle} onClose={onClose}>
			<div className="flex flex-col gap-3 pt-1">
				<p className="text-[13px] leading-snug text-muted">{t.joinHint}</p>
				<textarea
					value={link}
					onChange={(e) => setLink(e.target.value)}
					placeholder={t.joinPlaceholder}
					rows={4}
					spellCheck={false}
					autoCapitalize="off"
					autoCorrect="off"
					className="w-full resize-none break-all rounded-2xl border border-line bg-bg p-3 font-mono text-[12px] leading-relaxed outline-none focus:border-white/25"
				/>
				{problem && <ProblemText problem={problem} />}
				<button
					type="button"
					onClick={join}
					disabled={busy || !link.trim()}
					className="h-12 w-full rounded-full bg-brand text-[15px] font-semibold text-black hover:bg-brand-hover disabled:opacity-40"
				>
					{t.joinButton}
				</button>
			</div>
		</Sheet>
	);
}
