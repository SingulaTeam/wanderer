// The proxy for other devices on the local network: on or off, where it
// listens, and what they need to use it.
import { useEffect, useState } from 'react';
import { useI18n } from '../i18n';
import { core, type LanProxy } from '../lib/core';
import { Toggle } from './Toggle';

export function LanProxyField({ value, onChange }: { value: LanProxy; onChange: (p: LanProxy) => void }) {
	const { t } = useI18n();
	const [addresses, setAddresses] = useState<string[] | null>(null);
	const [port, setPort] = useState(String(value.port));
	const [qr, setQr] = useState<string | null>(null);
	const [copied, setCopied] = useState<string | null>(null);

	useEffect(() => {
		if (!value.enabled) return;
		core.lanAddresses().then(setAddresses).catch(() => setAddresses([]));
	}, [value.enabled]);

	// Listening on an address this device no longer has would do nothing:
	// take the first it has.
	const address = value.address && addresses?.includes(value.address) ? value.address : (addresses?.[0] ?? null);
	useEffect(() => {
		if (value.enabled && address !== value.address && addresses) onChange({ ...value, address });
	}, [value, address, addresses, onChange]);

	const socks = address ? `socks5://${value.user}:${value.password}@${address}:${value.port}` : null;
	const http = address ? `http://${value.user}:${value.password}@${address}:${value.port + 1}` : null;
	useEffect(() => {
		if (!socks) return setQr(null);
		core.qrCode(socks).then(setQr).catch(() => setQr(null));
	}, [socks]);

	const typePort = (s: string) => {
		setPort(s);
		const n = Number(s);
		if (Number.isInteger(n) && n >= 1024 && n < 65534) onChange({ ...value, port: n });
	};
	const copy = (text: string) => {
		navigator.clipboard
			.writeText(text)
			.then(() => {
				setCopied(text);
				setTimeout(() => setCopied(null), 1500);
			})
			.catch(console.error);
	};
	const renew = () => core.newPassword().then((password) => onChange({ ...value, password })).catch(console.error);

	return (
		<div className="flex flex-col gap-3">
			<label className="flex items-start justify-between gap-4">
				<span className="flex flex-col gap-1">
					<span className="text-[15px] font-medium">{t.lanProxy}</span>
					<span className="text-[13px] leading-snug text-muted">{t.lanProxyHint}</span>
				</span>
				<Toggle checked={value.enabled} onChange={(enabled) => onChange({ ...value, enabled })} />
			</label>

			{value.enabled && addresses !== null && (
				<div className="flex flex-col gap-3 rounded-2xl bg-bg p-3">
					{addresses.length === 0 ? (
						<p className="text-[13px] leading-snug text-muted">{t.lanProxyNoAddress}</p>
					) : (
						<>
							<Row label={t.lanProxyAddress}>
								<select
									value={address ?? ''}
									onChange={(e) => onChange({ ...value, address: e.target.value })}
									className="h-11 w-full min-w-0 rounded-xl border border-line bg-card px-3 font-mono text-[13px] outline-none focus:border-white/25"
								>
									{addresses.map((a) => (
										<option key={a} value={a}>
											{a}
										</option>
									))}
								</select>
							</Row>
							<Row label={t.lanProxyPort}>
								<input
									value={port}
									onChange={(e) => typePort(e.target.value)}
									inputMode="numeric"
									className="h-11 w-full min-w-0 rounded-xl border border-line bg-card px-3 font-mono text-[13px] outline-none focus:border-white/25"
								/>
							</Row>
							<Row label={t.lanProxyUser}>
								<Secret text={value.user} copied={copied === value.user} copy={copy} label={t.copy} done={t.copied} />
							</Row>
							<Row label={t.lanProxyPassword}>
								<Secret text={value.password} copied={copied === value.password} copy={copy} label={t.copy} done={t.copied} />
							</Row>
							{qr && (
								// Drawn by the core from the proxy's URL alone.
								<div
									className="mx-auto w-full max-w-[200px] rounded-2xl bg-white p-2 [&>svg]:h-auto [&>svg]:w-full"
									dangerouslySetInnerHTML={{ __html: qr }}
								/>
							)}
							{[socks, http].map(
								(url) =>
									url && (
										<button
											key={url}
											type="button"
											onClick={() => copy(url)}
											className="min-h-11 break-all rounded-xl bg-white/[0.04] px-3 py-2 text-left font-mono text-[11px] leading-relaxed text-muted hover:bg-white/[0.07]"
										>
											{copied === url ? t.copied : url}
										</button>
									),
							)}
							<button
								type="button"
								onClick={renew}
								className="h-11 w-full rounded-full border border-white/[0.12] text-sm font-medium hover:bg-white/[0.04]"
							>
								{t.lanProxyNewPassword}
							</button>
							<p className="text-[12px] leading-snug text-muted">{t.lanProxyReconnect}</p>
						</>
					)}
				</div>
			)}
		</div>
	);
}

function Row({ label, children }: { label: string; children: React.ReactNode }) {
	return (
		<div className="flex flex-col gap-1.5">
			<span className="text-xs text-muted">{label}</span>
			{children}
		</div>
	);
}

function Secret({
	text,
	copied,
	copy,
	label,
	done,
}: {
	text: string;
	copied: boolean;
	copy: (s: string) => void;
	label: string;
	done: string;
}) {
	return (
		<div className="flex items-center gap-2 rounded-xl border border-line bg-card p-1 pl-3">
			<span className="min-w-0 flex-1 truncate font-mono text-[13px]">{text}</span>
			<button type="button" onClick={() => copy(text)} className="h-9 shrink-0 rounded-lg bg-white/[0.06] px-3 text-sm hover:bg-white/10">
				{copied ? done : label}
			</button>
		</div>
	);
}
