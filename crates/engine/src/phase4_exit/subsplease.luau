local endpoint = "https://subsplease.org/api/"

local function published(release)
    -- Search returns time as MM/DD/YY. Prefer the full timestamp when present.
    local timestamp = autumn.time.parse(release.release_date or "")
    if timestamp then
        return timestamp
    end
    local month, day, year = string.match(release.time or "", "^(%d%d)/(%d%d)/(%d%d)$")
    if year then
        return autumn.time.parse("20" .. year .. "-" .. month .. "-" .. day .. " 00:00")
    end
end

local function search(request)
    local url = autumn.url.build(endpoint, { f = "search", tz = "UTC", s = request.keyword })
    local response = autumn.http.fetch({ url = url })
    if response.status ~= 200 then
        error("SubsPlease returned HTTP " .. response.status)
    end

    local rows = {}
    for _, release in pairs(autumn.json.decode(response.body)) do
        local date = published(release)
        for _, download in ipairs(release.downloads) do
            if download.magnet and download.magnet ~= "" then
                table.insert(rows, {
                    name = string.format("[SubsPlease] %s - %s (%sp)", release.show, release.episode, download.res),
                    magnet_url = download.magnet,
                    published = date,
                })
            end
        end
    end
    return rows
end

return { search = search }
