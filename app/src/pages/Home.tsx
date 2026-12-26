// The home screen: the orbit, where it connects, and what is going on.
import { useCallback, useEffect, useState } from 'react';
import { useActiveWallet, useDisconnect } from 'thirdweb/react';
import { Logo } from '../components/Logo';
import { OrbitButton, type Orbit } from '../components/OrbitButton';
import { Bolt, RouteSheet } from '../components/RouteSheet';
import { SettingsSheet } from '../components/SettingsSheet';
import { DiagnosticsSheet } from '../components/DiagnosticsSheet';
import { JoinSheet } from '../components/JoinSheet';
import { ShareSheet } from '../components/ShareSheet';
import { onOpenUrl } from '@tauri-apps/plugin-deep-link';
import { SubscriptionCard } from '../components/SubscriptionCard';
import { SubscriptionsSheet } from '../components/SubscriptionsSheet';
import { PlanSheet } from '../components/PlanSheet';
import { UpdateBanner, useUpdateHidden } from '../components/UpdateBanner';
import { SigningFlow } from '../components/SigningFlow';
import type { Step } from '../components/Splash';
import { Progress } from '../components/Progress';
import { Flag } from '../components/Flag';
import { WindowControls } from '../components/WindowControls';
import { useI18n } from '../i18n';
import { useAccount } from '../lib/account';
import { useExplain } from '../lib/problem';
import {
	core,
	onReadiness,
	onState,
	onTraffic,
	onUpdate,
	type Locations,
	type Readiness,
	type Settings,
	type State,
	type Traffic,
	type Update,
} from '../lib/core';

/** How long the start waits for the list of countries once it can be asked for. */
const LOCATIONS_PATIENCE_MS = 6_000;

export default function Home({
	address,
	onWaiting,
}: {
	address: string;
	/** Told what the screen waits for before it can be shown; null once it is. */
	onWaiting: (step: Step | null) => void;
}) {
	const { t, country, locale } = useI18n();
	const [readiness, setReadiness] = useState<Readiness>({ ready: 'starting' });
	const [state, setState] = useState<State>({ state: 'disconnected' });
	const [traffic, setTraffic] = useState<Traffic>({ up: 0, down: 0 });
	const [settings, setSettings] = useState<Settings | null>(null);
	const [update, setUpdate] = useState<Update | null>(null);
	const [updateHidden, hideUpdate] = useUpdateHidden(update);
	const [locations, setLocations] = useState<Locations | null>(null);
	const [locating, setLocating] = useState(true);
	const [impatient, setImpatient] = useState(false);
	// Whether the screen has been shown: from then on nothing hides it but
	// the core starting anew.
	const [shown, setShown] = useState(false);
	const [sheet, setSheet] = useState<'route' | 'settings' | 'subscriptions' | 'diagnostics' | 'plan' | 'share' | 'join' | null>(null);
	// A shared link that opened the app, to confirm before connecting.
	const [joinLink, setJoinLink] = useState('');
	const [since, setSince] = useState<number | null>(null);
	const [now, setNow] = useState(Date.now());
	// The notice the person has hidden, by when it happened.
	const [dismissed, setDismissed] = useState<number | null>(null);
	const wallet = useActiveWallet();
	const { disconnect } = useDisconnect();
	const sub = useAccount(readiness.ready === 'yes');
	const explain = useExplain();

	useEffect(() => {
		// The events say more than an answer from before them.
		core.readiness().then((r) => r.ready !== 'starting' && setReadiness(r)).catch(console.error);
		core.state().then(setState).catch(console.error);
		core.settings().then(setSettings).catch(console.error);
		// Known from an earlier run, until the event says otherwise.
		core.update().then((u) => u && setUpdate(u)).catch(console.error);
		const stops = [onReadiness(setReadiness), onState(setState), onTraffic(setTraffic), onUpdate(setUpdate)];
		return () => {
			stops.forEach((s) => s.then((f) => f()));
		};
	}, []);

	// A `singula://share/…` link opened the app (a phone): offer to connect.
	useEffect(() => {
		const stop = onOpenUrl((urls) => {
			const link = urls.find((u) => u.startsWith('singula://share/'));
			if (link) {
				setJoinLink(link);
				setSheet('join');
			}
		}).catch(() => undefined); // Only registered on a phone.
		return () => {
			stop.then((f) => f?.());
		};
	}, []);

	const loadLocations = useCallback(() => {
		setLocating(true);
		core
			.locations()
			.then(setLocations)
			// The list from before, if there is one, is better than none.
			.catch(console.error)
			.finally(() => setLocating(false));
	}, []);
	useEffect(() => {
		if (readiness.ready !== 'yes') return;
		loadLocations();
		const timer = setTimeout(() => setImpatient(true), LOCATIONS_PATIENCE_MS);
		return () => clearTimeout(timer);
	}, [readiness.ready, loadLocations]);

	// The session's clock starts when it first carries traffic, and keeps
	// running through a reconnect.
	useEffect(() => {
		if (state.state === 'connected') setSince((s) => s ?? Date.now());
		else if (state.state !== 'holding') setSince(null);
	}, [state.state]);
	useEffect(() => {
		if (since === null) return;
		const timer = setInterval(() => setNow(Date.now()), 1000);
		return () => clearInterval(timer);
	}, [since]);

	const save = (next: Settings) => {
		setSettings(next);
		core.saveSettings(next).catch(console.error);
	};

	const s = state.state;
	// Connected through someone else's sessions, by a link.
	const joined = s === 'connected' && state.nodes.length === 0;
	const live = s === 'connecting' || s === 'connected' || s === 'holding' || s === 'disconnecting';
	const stopping = s === 'disconnecting';

	// Until it is known what there is to press, there is nothing to press. A
	// connection under way is shown at once, though: it must be possible to
	// stop it.
	const waiting: Step | null =
		readiness.ready === 'starting' || !settings
			? 'network'
			: readiness.ready === 'no' || live || shown
				? null
				: !sub.account && !sub.unread
					? 'account'
					: sub.active && !locations && locating && !impatient
						? 'locations'
						: null;
	useEffect(() => {
		onWaiting(waiting);
		if (waiting === null && readiness.ready === 'yes') setShown(true);
	}, [waiting, readiness.ready, onWaiting]);
	// Signed out: the next sign-in starts from the beginning.
	useEffect(() => () => onWaiting('network'), [onWaiting]);

	const orbit: Orbit =
		s === 'connected' ? 'on' : s === 'holding' ? 'holding' : s === 'connecting' ? 'connecting' : stopping ? 'stopping' : 'idle';
	const press = () => (live ? core.disconnect() : core.connect()).catch(console.error);

	// A plan bought in simple mode is the route it was bought for.
	const bought = (slots: number) => {
		setSheet(null);
		if (!settings || settings.mode !== 'simple') return;
		const r = settings.route;
		save({ ...settings, route: slots >= 3 ? [r[0] ?? null, null, r[r.length - 1] ?? null] : [r[0] ?? null] });
	};

	const apply = (route: Pick<Settings, 'route' | 'same_operator'>) => {
		if (!settings) return;
		const next = { ...settings, ...route };
		setSettings(next);
		setSheet(null);
		// Connected elsewhere: move there now; the guard holds throughout.
		core
			.saveSettings(next)
			.then(() => (live ? core.connect() : undefined))
			.catch(console.error);
	};

	// Where the chain runs: the nodes' countries once connected, else the
	// countries asked for.
	const route: (string | null)[] =
		s === 'connected' ? state.nodes.map((n) => locations?.nodes[String(n)] ?? null) : (settings?.route ?? [null]);
	// Whether the route asked for could run through a node it does not now.
	const using = s === 'connected' ? state.nodes : [];
	const others = Object.entries(locations?.nodes ?? {}).some(
		([id, code]) => !using.includes(Number(id)) && settings?.route.some((c) => c === null || c === code),
	);
	const exitCountry = s === 'connected' ? route[route.length - 1] : null;
	const until = sub.active?.expires_at
		? new Date(sub.active.expires_at * 1000).toLocaleDateString(locale, { day: 'numeric', month: 'short' })
		: null;

	let title = t.notProtected;
	let detail = t.notProtectedDetail;
	if (readiness.ready === 'no') [title, detail] = [t.notReady, readiness.reason];
	else if (s === 'connecting') detail = t.connectingDetail;
	else if (joined) [title, detail] = [t.protected, t.sharedConnectionDetail];
	else if (s === 'connected')
		[title, detail] = [
			t.protected,
			[exitCountry && country(exitCountry), state.transport === 'xhttp' ? 'xHTTP' : 'Vision', state.cover]
				.filter(Boolean)
				.join(' · '),
		];
	else if (s === 'holding')
		// Why, unless that is all there is to say.
		detail = state.problem.kind === 'lost' ? t.reconnectingDetail : explain(state.problem);
	else if (stopping) [title, detail] = [t.disconnecting, t.disconnectingDetail];
	else if (s === 'failed') [title, detail] = [t.stopped, explain(state.problem)];
	else if (!sub.account) [title, detail] = [t.accountUnread, t.accountUnreadDetail];
	else if (!sub.active) detail = t.needSubscription;

	if (waiting) return null;
	return (
		<div className="relative mx-auto flex h-full max-w-md flex-col overflow-hidden">
			<Glow orbit={orbit} />

			{/* The title bar: drag the window by it. Its children let clicks
			    through to it, apart from the buttons. */}
			<header data-tauri-drag-region className="relative flex items-center justify-between gap-2 px-5 pt-4">
				<div className="pointer-events-none">
					<Logo />
				</div>
				<div data-tauri-drag-region className="h-11 flex-1" />
				<button
					type="button"
					aria-label={t.settings}
					onClick={() => setSheet('settings')}
					className="flex h-11 w-11 items-center justify-center rounded-full border border-line bg-card hover:border-white/20"
				>
					<svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
						<path d="M4 7h10M18 7h2M4 17h4M12 17h8" />
						<circle cx="16" cy="7" r="2" />
						<circle cx="10" cy="17" r="2" />
					</svg>
				</button>
				<WindowControls />
			</header>

			<div className="relative flex min-h-[44px] items-center justify-center gap-1 px-5 pt-3.5">
				<Chip
					s={s}
					since={since}
					now={now}
					until={until}
					hasSubscription={!!sub.active}
					onSubscriptions={() => setSheet('subscriptions')}
				/>
				{/* Here rather than under the stats: the connected screen must fit
				    a small window and a phone without squeezing the orbits. */}
				{s === 'connected' && !joined && (
					<button type="button" onClick={() => setSheet('share')} className="group flex min-h-11 items-center px-1">
						<span className="inline-flex h-[30px] items-center gap-1.5 rounded-full border border-line bg-card px-3 text-xs text-brand group-hover:border-brand/35">
							<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
								<path d="M4 12v7a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-7M12 3v12M7 8l5-5 5 5" />
							</svg>
							{t.share}
						</span>
					</button>
				)}
			</div>

			<main className="relative flex min-h-0 flex-1 flex-col items-center justify-center gap-6 px-5 [@media(max-height:700px)]:gap-4">
				<div className="flex w-full flex-col gap-2 text-center">
					{(s === 'connecting' || s === 'holding') && readiness.ready !== 'no' ? (
						<Progress step={state.step ?? null} hops={settings?.route.length ?? 1} note={detail} holding={s === 'holding'} />
					) : (
						<>
							<h1 className="text-[26px] font-semibold tracking-tight">{title}</h1>
							{detail && <p className="mx-auto max-w-[300px] break-words text-sm leading-snug text-muted">{detail}</p>}
						</>
					)}
				</div>

				{state.state === 'connected' && state.notice && state.notice.at !== dismissed && (
					<NoticeBanner text={t.notice[state.notice.kind]} dismiss={t.dismiss} onDismiss={() => setDismissed(state.notice?.at ?? null)} />
				)}

				<OrbitButton
					orbit={orbit}
					disabled={stopping || (!live && (readiness.ready !== 'yes' || !sub.active))}
					onPress={press}
				/>

				{s === 'connected' && (
					<div className="grid w-full grid-cols-2 gap-2.5">
						<Stat label={t.down} value={bytes(traffic.down)} />
						<Stat label={t.up} value={bytes(traffic.up)} />
					</div>
				)}
				{!live && readiness.ready === 'yes' && (
					<button
						type="button"
						onClick={() => {
							setJoinLink('');
							setSheet('join');
						}}
						className="-mt-4 min-h-11 px-4 text-sm text-muted hover:text-fg"
					>
						{t.joinByLink}
					</button>
				)}
				{readiness.ready === 'no' && (
					<button type="button" onClick={() => core.retry().catch(console.error)} className="min-h-11 text-sm text-brand hover:text-brand-hover">
						{t.tryAgain}
					</button>
				)}
			</main>

			<footer className="relative flex flex-col gap-3 px-5 pb-7 [@media(max-height:700px)]:pb-4">
				{s === 'holding' || stopping ? (
					<>
						<button
							type="button"
							onClick={press}
							disabled={stopping}
							aria-busy={stopping}
							className="inline-flex min-h-[52px] w-full items-center justify-center gap-2.5 rounded-full border border-white/[0.12] text-[15px] font-medium hover:bg-white/[0.04] disabled:cursor-default disabled:text-muted disabled:hover:bg-transparent"
						>
							{stopping && (
								<span aria-hidden="true" className="h-4 w-4 animate-spin rounded-full border-2 border-white/20 border-t-white/70" />
							)}
							{stopping ? t.disconnecting : t.disconnectAndLift}
						</button>
						<p className="text-center text-xs leading-snug text-muted">{t.liftWarning}</p>
					</>
				) : joined ? (
					<div className="flex min-h-[68px] w-full flex-col justify-center gap-0.5 rounded-[20px] border border-line bg-card px-4 py-3">
						<span className="truncate text-[15px] font-medium">{t.sharedConnection}</span>
						<span className="truncate text-[13px] text-muted">{t.sharedConnectionDetail}</span>
					</div>
				) : readiness.ready === 'yes' && sub.account && !sub.active ? (
					<SubscriptionCard
						sub={sub}
						busyNetwork={live}
						onManage={() => setSheet('subscriptions')}
						onChoosePlan={() => setSheet('plan')}
					/>
				) : live || sub.active ? (
					<RouteCard
						route={route}
						star={s === 'connected' && state.nodes.length === 1 ? state.nodes[0] : null}
						count={locations?.countries.length ?? null}
						onAnother={s === 'connected' && others ? () => core.anotherNode().catch(console.error) : null}
						onOpen={() => {
							loadLocations();
							setSheet('route');
						}}
					/>
				) : null}
				{update && !stopping && (update.required || (!updateHidden && s !== 'holding')) ? (
					<UpdateBanner update={update} s={s} onHide={hideUpdate} />
				) : s !== 'holding' && !stopping && (
					<div className="flex flex-wrap justify-center gap-2">
						<Pill>
							{t.transport} ·{' '}
							{settings?.transport === 'vision' ? 'Vision' : settings?.transport === 'xhttp' ? 'xHTTP' : t.transportAuto}
						</Pill>
						<Pill>{t.killSwitchOn}</Pill>
					</div>
				)}
			</footer>

			{sheet === 'route' && settings && (
				<RouteSheet
					locations={locations}
					locating={locating}
					onReload={loadLocations}
					settings={settings}
					mode={settings.mode}
					slots={sub.current?.slots ?? null}
					live={live}
					onApply={apply}
					onUpgrade={() => setSheet('subscriptions')}
					onClose={() => setSheet(null)}
				/>
			)}
			{sheet === 'settings' && settings && (
				<SettingsSheet
					settings={settings}
					address={address}
					update={update}
					onChange={save}
					onSignOut={() => wallet && disconnect(wallet)}
					onOpen={setSheet}
					onClose={() => setSheet(null)}
				/>
			)}
			{sheet === 'subscriptions' && (
				<SubscriptionsSheet
					sub={sub}
					mode={settings?.mode ?? 'simple'}
					busyNetwork={live}
					onChoosePlan={() => setSheet('plan')}
					onClose={() => setSheet(null)}
				/>
			)}
			{sheet === 'plan' && settings && (
				<PlanSheet
					sub={sub}
					mode={settings.mode}
					busyNetwork={live}
					onMode={(mode) => save({ ...settings, mode })}
					onBought={bought}
					onClose={() => setSheet(null)}
				/>
			)}
			{sheet === 'diagnostics' && <DiagnosticsSheet onClose={() => setSheet(null)} />}
			{sheet === 'share' && <ShareSheet onClose={() => setSheet(null)} />}
			{sheet === 'join' && <JoinSheet initial={joinLink} onJoined={() => setSheet(null)} onClose={() => setSheet(null)} />}
			<SigningFlow />
		</div>
	);
}

function Glow({ orbit }: { orbit: Orbit }) {
	const cls =
		orbit === 'on'
			? 'left-1/2 top-[150px] h-[300px] w-[300px] -translate-x-1/2 bg-brand/20'
			: orbit === 'holding'
				? 'left-1/2 top-[170px] h-[240px] w-[240px] -translate-x-1/2 bg-hold/10'
				: '-right-36 -top-44 h-[420px] w-[420px] bg-brand/10';
	return <div aria-hidden="true" className={`pointer-events-none absolute rounded-full blur-[90px] transition-all duration-700 ${cls}`} />;
}

function Chip({
	s,
	since,
	now,
	until,
	hasSubscription,
	onSubscriptions,
}: {
	s: State['state'];
	since: number | null;
	now: number;
	until: string | null;
	hasSubscription: boolean;
	onSubscriptions: () => void;
}) {
	const { t } = useI18n();
	if (s === 'holding' || s === 'disconnecting')
		return (
			<span className="inline-flex h-[30px] items-center gap-2 rounded-full border border-hold/35 bg-hold/[0.08] px-3 text-xs text-hold-soft">
				<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
					<rect x="5" y="11" width="14" height="10" rx="2" />
					<path d="M8 11V8a4 4 0 0 1 8 0v3" />
				</svg>
				{t.killSwitchHolding}
			</span>
		);
	if (s === 'connected' && since !== null)
		return (
			<span className="inline-flex h-[30px] items-center gap-2 rounded-full border border-brand/35 bg-brand/[0.08] px-3 text-xs tabular-nums text-brand-soft">
				<span className="h-1.5 w-1.5 rounded-full bg-brand" />
				{t.session(clock(now - since))}
			</span>
		);
	if (!hasSubscription || !until) return null;
	return (
		<button
			type="button"
			onClick={onSubscriptions}
			className="inline-flex h-[30px] items-center gap-2 rounded-full border border-line bg-card px-3 text-xs text-muted hover:border-white/20 hover:text-fg"
		>
			<span className="h-1.5 w-1.5 rounded-full bg-ok" />
			{t.subscriptionActive(until)}
		</button>
	);
}

function RouteCard({
	route,
	star,
	count,
	onAnother,
	onOpen,
}: {
	/** A country for each hop; null for any. */
	route: (string | null)[];
	/** The node of a single-hop connection. */
	star: number | null;
	count: number | null;
	/** Moves to another node of the same route; null when there is none. */
	onAnother: (() => void) | null;
	onOpen: () => void;
}) {
	const { t, country } = useI18n();
	const single = route.length === 1;
	const code = route[0] ?? null;
	const title = single ? (code ? country(code) : t.auto) : t.hopsCount(route.length);
	const detail = !single
		? route.map((c) => (c ? country(c) : t.anyCountry)).join(' → ')
		: star !== null
			? t.star(star)
			: code
				? t.location
				: count !== null
					? `${t.autoDetail} · ${t.countriesCount(count)}`
					: t.autoDetail;
	const card = (
		<button
			type="button"
			onClick={onOpen}
			className="flex min-h-[68px] w-full min-w-0 flex-1 items-center gap-3.5 rounded-[20px] border border-line bg-card px-4 py-3 text-left hover:border-white/20"
		>
			<span className="flex shrink-0">
				{route.map((c, i) => (
					<span key={i} className={`rounded-full ${i > 0 ? '-ml-3 ring-2 ring-card' : ''}`}>
						{c ? (
							<Flag code={c} size={single ? 42 : 34} />
						) : (
							<span
								style={{ width: single ? 42 : 34, height: single ? 42 : 34 }}
								className="flex items-center justify-center rounded-full bg-[#2a1a12] text-brand"
							>
								<Bolt />
							</span>
						)}
					</span>
				))}
			</span>
			<span className="flex min-w-0 flex-1 flex-col gap-0.5">
				<span className="truncate text-[15px] font-medium">{title}</span>
				<span className="truncate text-[13px] text-muted">{detail}</span>
			</span>
			<svg className="shrink-0" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="#a1a1aa" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
				<path d="m9 6 6 6-6 6" />
			</svg>
		</button>
	);
	if (!onAnother) return card;
	return (
		<div className="flex w-full items-stretch gap-2">
			{card}
			<button
				type="button"
				onClick={onAnother}
				className="flex w-[76px] shrink-0 flex-col items-center justify-center gap-1 rounded-[20px] border border-line bg-card px-1 text-center text-[11px] leading-tight text-muted hover:border-white/20 hover:text-fg"
			>
				<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
					<path d="M4 8h14l-4-4M20 16H6l4 4" />
				</svg>
				{single ? t.anotherNode : t.anotherRoute}
			</button>
		</div>
	);
}

function Stat({ label, value }: { label: string; value: string }) {
	return (
		<div className="flex flex-col gap-1 rounded-2xl bg-white/[0.04] px-3.5 py-3">
			<span className="text-xs text-muted">{label}</span>
			<span className="text-lg font-semibold tabular-nums">{value}</span>
		</div>
	);
}

/** What the network did and what the app did about it, until hidden. */
function NoticeBanner({ text, dismiss, onDismiss }: { text: string; dismiss: string; onDismiss: () => void }) {
	return (
		<div role="status" className="flex w-full max-w-[360px] items-start gap-1 rounded-2xl border border-line bg-card py-1 pl-4 pr-1">
			<p className="min-w-0 flex-1 break-words py-2.5 text-[13px] leading-snug text-muted">{text}</p>
			<button
				type="button"
				aria-label={dismiss}
				onClick={onDismiss}
				className="flex h-11 w-11 shrink-0 items-center justify-center rounded-full text-muted hover:text-white"
			>
				<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" aria-hidden="true">
					<path d="M6 6l12 12M18 6L6 18" />
				</svg>
			</button>
		</div>
	);
}

function Pill({ children }: { children: React.ReactNode }) {
	return <span className="inline-flex h-7 items-center rounded-full bg-white/[0.04] px-3 text-xs text-muted">{children}</span>;
}

function clock(ms: number): string {
	const total = Math.max(0, Math.floor(ms / 1000));
	const pad = (n: number) => String(n).padStart(2, '0');
	return `${pad(Math.floor(total / 3600))}:${pad(Math.floor((total % 3600) / 60))}:${pad(total % 60)}`;
}

function bytes(n: number): string {
	const units = ['B', 'KB', 'MB', 'GB', 'TB'];
	let i = 0;
	while (n >= 1024 && i < units.length - 1) {
		n /= 1024;
		i++;
	}
	return `${n.toFixed(i ? 1 : 0)} ${units[i]}`;
}
