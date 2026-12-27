const answer = await chrome.runtime.sendMessage({ type: "status" });
document.getElementById("state").textContent = answer.error ?? "Connected to the app.";
