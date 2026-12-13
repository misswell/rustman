pm.cookies.set("script_cookie", "script_value");
pm.test("cookie is visible to the script", function () {
    pm.expect(pm.cookies.get("script_cookie")).to.equal("script_value");
});
