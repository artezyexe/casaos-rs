// CasaOS-RS: hide the built-in App Store tile.
//
// This port does not include casaos-app-management, so the App Store has no
// catalogue to show. The Files tile is a built-in of the UI itself and keeps
// working against the Rust API. Loaded by index.html as /js/custom.js.
(function () {
	"use strict";

	// The tile's own CSS uses display:flex !important, so hiding needs a
	// matching !important rule keyed by our attribute.
	var style = document.createElement("style");
	style.textContent =
		'.app-card[data-casaos-rs-hidden="app-store"]{display:none!important}';
	document.head.appendChild(style);

	function hideStore() {
		var cards = document.querySelectorAll(".app-card");
		for (var i = 0; i < cards.length; i++) {
			var card = cards[i];
			var label = (card.innerText || "").trim();
			if (label.indexOf("App Store") !== -1) {
				card.style.display = "none";
				card.setAttribute("data-casaos-rs-hidden", "app-store");
			}
		}
	}

	if (document.readyState === "loading") {
		document.addEventListener("DOMContentLoaded", hideStore);
	} else {
		hideStore();
	}

	new MutationObserver(hideStore).observe(document.documentElement, {
		childList: true,
		subtree: true,
	});

	// The app grid refreshes every 5 s; the observer covers it, this is a
	// cheap belt-and-braces pass for re-renders that reuse the same nodes.
	setInterval(hideStore, 5000);
})();
