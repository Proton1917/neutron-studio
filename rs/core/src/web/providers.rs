use super::{CHANGED, FETCH, INVALID, Page, SEARCH, Service, network};
use regex::Regex;
use reqwest::Url;
use serde_json::{Value, json};
pub(super) struct Request<'a> {
    pub service: &'a Service,
    pub op: &'a str,
    pub auth: Option<String>,
    pub config: &'a Value,
    pub max: usize,
    pub rules: &'a [Regex],
    pub proxy: Option<&'a str>,
    pub bypass: &'a str,
}
impl Service {
    pub(super) fn validate(&self, feature: &str, cfg: &Value) -> Result<(), String> {
        let default = match (self.id.as_str(), feature) {
            ("fetch", "fetchUrls") | ("duckduckgo", "searchKeywords") => {
                return if self.host.is_empty() {
                    Ok(())
                } else {
                    Err(CHANGED.into())
                };
            }
            ("searxng", "searchKeywords") => "http://localhost:8080",
            ("exa-mcp", "searchKeywords") => "https://mcp.exa.ai/mcp",
            ("jina", "fetchUrls") => "https://r.jina.ai",
            ("jina", "searchKeywords") => "https://s.jina.ai",
            ("firecrawl", _) => "https://api.firecrawl.dev",
            ("exa", _) => "https://api.exa.ai",
            ("querit", _) => "https://api.querit.ai",
            ("deepseek", _) => "https://api.deepseek.com",
            ("crawl4ai", "fetchUrls") => "https://api.crawl4ai.com",
            ("tavily", "searchKeywords") => "https://api.tavily.com",
            ("zhipu", "searchKeywords") => "https://open.bigmodel.cn/api/paas/v4/web_search",
            ("parallel", "searchKeywords") => "https://api.parallel.ai",
            ("serply", "searchKeywords") => "https://api.serply.io",
            ("bocha", "searchKeywords") => "https://api.bochaai.com",
            ("stepfun", "searchKeywords" | "searchImages") => "https://api.stepfun.com",
            ("desearch", "searchKeywords") => "https://api.desearch.ai",
            ("searchapi", "searchKeywords") => "https://www.searchapi.io",
            ("serpkite", "searchKeywords") => "https://api.serpkite.com",
            ("yuanbao", "searchKeywords") => "https://api.wsa.cloud.tencent.com",
            _ => return Err(CHANGED.into()),
        };
        if self.host
            != cfg["capabilities"][feature]["apiHost"]
                .as_str()
                .unwrap_or(default)
        {
            return Err(CHANGED.into());
        }
        let url = Url::parse(&self.host).map_err(|_| CHANGED)?;
        if url.username() != ""
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.has_host()
            || !(url.scheme() == "https"
                || (url.scheme() == "http"
                    && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))))
        {
            return Err("请填写不含凭据的 HTTPS 地址或本机回环服务。".into());
        }
        Ok(())
    }
}
impl Request<'_> {
    pub(super) async fn run(&self, input: &str) -> Result<Vec<Page>, String> {
        let id = self.service.id.as_str();
        if id == "fetch" {
            if self.proxy.is_some_and(|address| !address.is_empty()) {
                return Err("当前代理无法固定网页解析地址，请改用已授权的网页抓取服务。".into());
            }
            return Ok(vec![network::fetch(input, self.rules).await?]);
        }
        let base = if id == "duckduckgo" {
            "https://html.duckduckgo.com/html/"
        } else {
            self.service.host.trim_end_matches('/')
        };
        let url = Url::parse(base).map_err(|_| CHANGED)?;
        let local = matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
        let (client, _) = crate::transport::client_for(
            if local { Some("") } else { self.proxy },
            self.bypass,
            base,
        )
        .map_err(|_| CHANGED)?;
        let max = self.max;
        let get = |path: &str| client.get(format!("{base}{path}"));
        let post = |path: &str, body: Value| client.post(format!("{base}{path}")).json(&body);
        let search = |body: Value| post("/search", body);
        let v1 = if base.ends_with("/v1") { "" } else { "/v1" };
        let mut request = match (id, self.op) {
            ("duckduckgo", SEARCH) => get("").query(&[("q", input)]),
            ("searxng", SEARCH) => {
                let mut req =
                    get("/search").query(&[("q", input), ("language", "auto"), ("format", "json")]);
                if let Some(engines) = self.config["engines"].as_array().filter(|a| !a.is_empty()) {
                    let names = engines
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(",");
                    req = req.query(&[("engines", names)]);
                }
                if let Some(user) = self.config["basicAuthUsername"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                {
                    req = req.basic_auth(user, self.auth.as_deref());
                }
                req
            }
            ("exa-mcp", SEARCH) => post(
                "",
                json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                    "name":"web_search_exa","arguments":{"query":input,"type":"auto","numResults":max,"livecrawl":"fallback"}
                }}),
            ),
            ("exa", SEARCH) => {
                search(json!({"query":input,"numResults":max,"contents":{"text":true}}))
            }
            ("exa", FETCH) => post("/contents", json!({"urls":[input],"text":true})),
            ("firecrawl", FETCH) => post("/v2/scrape", json!({"url":input,"formats":["markdown"]})),
            ("firecrawl", SEARCH) => post(
                "/v2/search",
                json!({"query":input,"limit":max,"scrapeOptions":{"formats":["markdown"]}}),
            ),
            ("jina", SEARCH) => {
                let mut url = url.clone();
                url.path_segments_mut()
                    .map_err(|_| CHANGED)?
                    .pop_if_empty()
                    .push(input);
                client.get(url)
            }
            ("jina", FETCH) => get(&format!("/{input}")).header("X-Retain-Images", "none"),
            ("deepseek", SEARCH) => post(
                "/v1/tools/search",
                json!({"query":input.chars().take(128).collect::<String>(),"count":max.min(50)}),
            ),
            ("deepseek", FETCH) => post("/v1/tools/fetch", json!({"url":input})),
            ("tavily", SEARCH) => search(json!({"query":input,"max_results":max})),
            ("zhipu", SEARCH) => post(
                "",
                json!({"search_query":input,"search_engine":"search_std","search_intent":false}),
            ),
            ("parallel", SEARCH) => post(
                "/v1/search",
                json!({"objective":input,"search_queries":[input],"advanced_settings":{"max_results":max}}),
            ),
            ("bocha", SEARCH) => post(
                "/v1/web-search",
                json!({"query":input,"count":max,"summary":true}),
            ),
            ("stepfun", SEARCH) => post(
                &format!("{v1}/search"),
                json!({"query":input,"n":max.min(20)}),
            ),
            ("querit", SEARCH) => post(&format!("{v1}/search"), json!({"query":input,"count":max})),
            ("querit", FETCH) => post(
                &format!("{v1}/contents"),
                json!({"urls":[input],"format":"markdown","extrasMeta":true}),
            ),
            ("serpkite", SEARCH) => {
                get("/v1/search").query(&[("q", input), ("num", &max.to_string())])
            }
            ("searchapi", SEARCH) => {
                get("/api/v1/search").query(&[("engine", "google"), ("q", input)])
            }
            ("desearch", SEARCH) => get("/web").query(&[("query", input)]),
            ("serply", SEARCH) => {
                let encoded = input
                    .as_bytes()
                    .iter()
                    .map(|&byte| {
                        if byte.is_ascii_alphanumeric() {
                            (byte as char).to_string()
                        } else {
                            format!("%{byte:02X}")
                        }
                    })
                    .collect::<String>();
                get(&format!("/v1/search/q={encoded}&num={max}"))
            }
            ("yuanbao", SEARCH) => post(
                "/SearchPro",
                json!({"Query":input,"Cnt":max.div_ceil(10).min(5)*10}),
            ),
            ("crawl4ai", FETCH) => {
                if url
                    .host_str()
                    .is_some_and(|h| h == "crawl4ai.com" || h.ends_with(".crawl4ai.com"))
                {
                    if self.auth.is_none() {
                        return Err("Crawl4AI Cloud 需要密钥。".into());
                    }
                    post("/scrape", json!({"url":input,"format":"md"}))
                } else {
                    post("/md", json!({"url":input,"f":"fit"}))
                }
            }
            _ => return Err("此服务不支持所选操作。".into()),
        };
        if let Some(key) = &self.auth {
            request = match id {
                "exa" | "exa-mcp" | "parallel" | "serply" => request.header("x-api-key", key),
                "desearch" => request.header("Authorization", key),
                "duckduckgo" | "searxng" => request,
                _ => request.bearer_auth(key),
            }
        } else if !matches!(
            id,
            "duckduckgo" | "searxng" | "exa-mcp" | "firecrawl" | "crawl4ai"
        ) && (id, self.op) != ("jina", FETCH)
        {
            return Err("请先设置所选搜索服务的密钥。".into());
        }
        let accept = match id {
            "duckduckgo" => "text/html",
            "exa-mcp" => "application/json, text/event-stream",
            _ => "application/json",
        };
        let raw = network::read(network::send(request.header("Accept", accept)).await?).await?;
        if let Some(key) = &self.auth
            && raw.contains(key)
        {
            return Err("服务返回了敏感内容。".into());
        }
        parse(id, self.op, input, &raw)
    }
}

fn page(item: &Value, default: &str) -> Page {
    let field = |keys: &[&str]| {
        keys.iter().find_map(|k| {
            item.pointer(k)?
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
    };
    let content = field(&[
        "/markdown",
        "/text",
        "/content",
        "/summary",
        "/snippet",
        "/description",
        "/passage",
    ])
    .map(str::to_owned)
    .unwrap_or_else(|| {
        item["excerpts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n")
    });
    let url = field(&["/url", "/link", "/metadata/sourceURL"]).unwrap_or(default);
    let title = field(&[
        "/title",
        "/name",
        "/metadata/title",
        "/extrasMeta/title",
        "/site_name",
    ])
    .unwrap_or(url);
    Page {
        title: title.into(),
        url: url.into(),
        content,
    }
}

pub(super) fn parse(id: &str, op: &str, input: &str, raw: &str) -> Result<Vec<Page>, String> {
    if id == "exa-mcp" {
        return exa(raw);
    }
    if id == "duckduckgo" {
        return duckduckgo(raw);
    }
    let data: Value = serde_json::from_str(raw).map_err(|_| INVALID)?;
    if data["success"] == false
        || data["ok"] == false
        || !data["error"].is_null()
        || data["error_code"]
            .as_i64()
            .is_some_and(|code| code != 200 && code != 0)
    {
        return Err(INVALID.into());
    }
    if op == FETCH {
        let hit = match id {
            "jina" | "firecrawl" => &data["data"],
            "exa" | "querit" => &data["results"][0],
            _ => &data,
        };
        let result = page(hit, input);
        if result.content.is_empty() {
            return Err(INVALID.into());
        }
        return Ok(vec![result]);
    }
    let hits = match id {
        "querit" => &data["results"]["result"],
        "jina" if data["data"].is_array() => &data["data"],
        "firecrawl" => &data["data"]["web"],
        "bocha" => &data["data"]["webPages"]["value"],
        "zhipu" => &data["search_result"],
        "searchapi" => &data["organic_results"],
        "desearch" => &data["data"],
        "yuanbao" => &data["Response"]["Pages"],
        _ => &data["results"],
    }
    .as_array()
    .ok_or(INVALID)?;
    let mut results = Vec::new();
    for hit in hits {
        let entry = if id == "yuanbao" {
            let parsed = serde_json::from_str(hit.as_str().ok_or(INVALID)?).map_err(|_| INVALID)?;
            page(&parsed, "")
        } else {
            page(hit, "")
        };
        if !entry.url.is_empty() {
            results.push(entry)
        }
    }
    if results.is_empty() && !hits.is_empty() {
        return Err(INVALID.into());
    }
    Ok(results)
}

fn exa(raw: &str) -> Result<Vec<Page>, String> {
    let mut texts = Vec::new();
    let mut valid = false;
    if raw.starts_with("Title:") {
        texts.push(raw.to_string())
    }
    let frames: Vec<&str> = if raw.lines().any(|l| l.starts_with("data:")) {
        raw.lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .collect()
    } else {
        vec![raw]
    };
    for frame in frames {
        let Ok(data) = serde_json::from_str::<Value>(frame) else {
            continue;
        };
        if !data["error"].is_null() || data["result"]["isError"] == true {
            return Err(INVALID.into());
        }
        if let Some(parts) = data["result"]["content"].as_array() {
            valid = true;
            texts.extend(
                parts
                    .iter()
                    .filter_map(|part| part["text"].as_str().map(str::to_owned)),
            );
        }
    }
    if valid && texts.is_empty() {
        return Ok(vec![]);
    }
    let mut pages = Vec::new();
    for text in texts {
        if text.starts_with("No search results found.") {
            return Ok(vec![]);
        }
        let normalized = text.replace("\r\n", "\n");
        for part in normalized
            .split("\nTitle:")
            .map(|s| s.trim_start_matches("Title:").trim())
        {
            let Some(url) = part.lines().find_map(|line| line.strip_prefix("URL:")) else {
                continue;
            };
            let content = part
                .split_once("\nText:")
                .or_else(|| part.split_once("\nHighlights:"))
                .map_or("", |(_, v)| v.trim());
            pages.push(Page {
                title: part.lines().next().unwrap_or("").into(),
                url: url.trim().into(),
                content: content.into(),
            });
        }
    }
    if pages.is_empty() {
        return Err(INVALID.into());
    }
    Ok(pages)
}

fn duckduckgo(raw: &str) -> Result<Vec<Page>, String> {
    let doc = dom_query::Document::from(raw);
    let mut pages = vec![];
    for result in doc.select(".result").iter() {
        let link = result.select_single(".result__title a");
        let Some(href) = link.attr("href") else {
            continue;
        };
        if href.contains("y.js") {
            continue;
        }
        let address = if href.starts_with("//") {
            format!("https:{href}")
        } else {
            href.to_string()
        };
        let Ok(url) = Url::parse(&address) else {
            continue;
        };
        let target = url
            .query_pairs()
            .find(|(key, _)| key == "uddg")
            .map_or(address, |(_, v)| v.into_owned());
        pages.push(Page {
            url: target,
            title: link.text().trim().to_string(),
            content: result
                .select_single(".result__snippet")
                .text()
                .trim()
                .to_string(),
        });
    }
    if pages.is_empty() && (raw.contains("anomaly-modal") || raw.contains("anomaly.js")) {
        return Err("搜索服务要求人工验证。".into());
    }
    Ok(pages)
}
