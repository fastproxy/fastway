function main(config, profileName) {
    if (!profileName || !Array.isArray(config.rules)) throw Error("Expected a local rule list")
    config.rules.unshift("AND,((PROCESS-NAME,ExampleVPN),(DOMAIN-SUFFIX,corp.test)),DIRECT")
    return config
}
