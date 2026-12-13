pm.environment.set("environment-value", pm.environment.get("seed"));
pm.collectionVariables.set("collection-value", "collection");
pm.globals.set("global-value", "global");
pm.variables.set("local-value", pm.collectionVariables.get("collection-value"));
pm.iterationData.get("iteration");
