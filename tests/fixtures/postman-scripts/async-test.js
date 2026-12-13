pm.test("async assertion", async function () {
    const value = await Promise.resolve("ok");
    pm.expect(value).to.equal("ok");
});
