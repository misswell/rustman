const settled = await Promise.resolve("async-value");
pm.variables.set("promise-value", settled);

Promise.resolve("chained").then(value => {
    pm.variables.set("chained-value", value);
});
