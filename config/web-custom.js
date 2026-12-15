// CasaOS-RS UI overrides.
//
// The stock UI ships screens for services this port does not include. This
// file seeds a local session (no login screen), hides the App Store tile, the
// terminal/logs entry points and the merge-storage actions. Loaded by
// index.html as /js/custom.js before the deferred app bundle runs.
(function () {
	"use strict";

	// Single implicit local admin; nginx shims the user-service endpoints.
	// Runs while the document is still parsing, before the deferred Vue app.
	try {
		if (!localStorage.getItem("access_token")) {
			localStorage.setItem("access_token", "casaos-rs-local");
			localStorage.setItem("refresh_token", "casaos-rs-local");
			localStorage.setItem(
				"expires_at",
				String(Math.floor(Date.now() / 1000) + 31536000)
			);
			localStorage.setItem(
				"user",
				JSON.stringify({ username: "admin", nickname: "admin", avatar: "" })
			);
		}
		localStorage.setItem("version", "0.4.11");
		// One app tile: the sort hint is only noise.
		localStorage.setItem("appTitle1", "hide");
	} catch (err) {
		// Private mode with storage disabled: the UI will show its login page.
	}

	var style = document.createElement("style");
	style.textContent =
		'.app-card[data-casaos-rs-hidden="app-store"],[data-casaos-rs-hidden]{display:none!important}';
	document.head.appendChild(style);

	function hide(el, reason) {
		if (el && el.setAttribute) {
			el.setAttribute("data-casaos-rs-hidden", reason);
			// Bulma's .is-flex uses !important, so match it inline.
			el.style.setProperty("display", "none", "important");
		}
	}

	function hideAppStore() {
		var cards = document.querySelectorAll(".app-card");
		for (var i = 0; i < cards.length; i++) {
			var card = cards[i];
			var label = (card.innerText || "").trim();
			if (label.indexOf("App Store") !== -1) {
				hide(card, "app-store");
			}
		}
	}

	function hideUnsupportedPanels() {
		// Top bar terminal/logs button.
		var terminalIcons = document.querySelectorAll(
			'.top-bar [class*="terminal-outline"]'
		);
		for (var i = 0; i < terminalIcons.length; i++) {
			var box =
				terminalIcons[i].closest("div._fixed-height") ||
				terminalIcons[i].closest("div");
			hide(box, "terminal");
		}

		// Per-app console button (App Store is absent, kept for stray panels).
		var consoleButtons = document.querySelectorAll('[class*="mdi-console"]');
		for (var j = 0; j < consoleButtons.length; j++) {
			hide(
				consoleButtons[j].closest("button") || consoleButtons[j],
				"terminal"
			);
		}

		// No login: the account entry (and its logout) is meaningless.
		var accountIcons = document.querySelectorAll('[class*="account-outline"]');
		for (var a = 0; a < accountIcons.length; a++) {
			hide(
				accountIcons[a].closest(".navbar-item") ||
					accountIcons[a].closest("div") ||
					accountIcons[a],
				"account"
			);
		}

		// Custom install / external app entries need app-management.
		var plusIcons = document.querySelectorAll(
			'.home-section [class*="plus-outline"]'
		);
		for (var p = 0; p < plusIcons.length; p++) {
			hide(
				plusIcons[p].closest(".file-dropdown") ||
					plusIcons[p].closest("div") ||
					plusIcons[p],
				"add-app"
			);
		}

		var actions = document.querySelectorAll("button, a");
		for (var k = 0; k < actions.length; k++) {
			var text = (actions[k].innerText || "").trim().toLowerCase();
			if (text.indexOf("merge storages") !== -1) {
				hide(actions[k], "merge-storages");
			}
			if (text === "logout") {
				hide(actions[k], "logout");
			}
		}
	}

	function apply() {
		hideAppStore();
		hideUnsupportedPanels();
	}

	if (document.readyState === "loading") {
		document.addEventListener("DOMContentLoaded", apply);
	} else {
		apply();
	}

	new MutationObserver(apply).observe(document.documentElement, {
		childList: true,
		subtree: true,
	});

	// The app grid refreshes every 5 s; this covers nodes reused in place.
	setInterval(apply, 5000);
})();
