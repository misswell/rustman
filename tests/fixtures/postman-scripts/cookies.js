pm.cookies.set("script_cookie", "script_value");
pm.test("cookie is visible to the script", function () {
    pm.expect(pm.cookies.get("script_cookie")).to.equal("script_value");
});

const jar = pm.cookies.jar();
await jar.set("https://api.example.test/jar", "jar_cookie", "jar_value");
pm.test("Cookie Jar is available", async function () {
    const cookie = await jar.get("https://api.example.test/jar", "jar_cookie");
    pm.expect(cookie.value).to.equal("jar_value");
});
