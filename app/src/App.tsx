import { useEffect, useState } from 'react';
import { useActiveAccount, useAutoConnect } from 'thirdweb/react';
import { Splash, type Step } from './components/Splash';
import { core } from './lib/core';
import { serveSignatures } from './lib/signer';
import { chain, client, wallets } from './lib/thirdweb';
import Home from './pages/Home';
import Login from './pages/Login';

export default function App() {
	const account = useActiveAccount();
	// Signs in again with the wallet of the last run. Paused offline: the
	// sign-in screen is shown then, as there is no telling for how long.
	const restoring = useAutoConnect({ client, wallets, chain });
	// What the home screen still waits for.
	const [waiting, setWaiting] = useState<Step | null>('network');

	// The core follows the signed-in account, and signs through it.
	useEffect(() => {
		if (!account) {
			core.signedOut().catch(console.error);
			return;
		}
		core.signedIn(account.address).catch(console.error);
		const stop = serveSignatures(account);
		return () => {
			stop.then((f) => f());
		};
	}, [account]);

	const step = account ? waiting : restoring.isPending && !restoring.isPaused ? 'signIn' : null;
	return (
		<>
			{account ? <Home address={account.address} onWaiting={setWaiting} /> : !step && <Login />}
			{step && <Splash step={step} />}
		</>
	);
}
