const nested = await pm.sendRequest({
    method: "POST",
    url: NESTED_URL,
    headers: {
        "Content-Type": "application/json",
        "X-From-Script": "yes"
    },
    body: {
        raw: JSON.stringify({ from: "postman-script" })
    }
});

pm.environment.set("nested-status", nested.code);
pm.expect(nested.json().ok).to.be.true;
