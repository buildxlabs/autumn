-- SubsPlease torrent provider (api_version 1).
--
-- This is the source published at
-- https://github.com/buildxlabs/autumn-extensions/blob/main/extensions/subsplease/main.luau
-- and used as the offline Phase 4 fixture in crates/engine/src/phase4_exit/.
-- The manifest in subsplease.manifest.json declares the host subsplease.org.

local endpoint = "https://subsplease.org/api/"

-- The API gives either a full RFC 2822 timestamp or a short MM/DD/YY date.
-- autumn.time.parse returns Unix seconds, which the published row field wants.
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
    -- An unparsable date is nil, which search simply leaves unset.
end

-- A provider chunk returns a table with exactly one function, `search`.
local function search(request)
    -- url.build sorts the query keys and form-encodes the values, so a space
    -- in the keyword becomes a '+'.
    local url = autumn.url.build(endpoint, { f = "search", tz = "UTC", s = request.keyword })

    -- http.fetch is a real HTTP request. It goes through the outbound guard,
    -- uses the declared host, and counts against the 8-requests-per-call cap.
    -- A non-200 status is returned, not raised, so check it here.
    local response = autumn.http.fetch({ url = url })
    if response.status ~= 200 then
        error("SubsPlease returned HTTP " .. response.status)
    end

    -- json.decode turns the body into Luau tables. JSON null becomes nil.
    local rows = {}
    for _, release in pairs(autumn.json.decode(response.body)) do
        local date = published(release)
        -- One release has several resolutions. Each with a magnet becomes one
        -- row; the magnet supplies the v1 infohash that search needs.
        for _, download in ipairs(release.downloads) do
            if download.magnet and download.magnet ~= "" then
                table.insert(rows, {
                    name = string.format(
                        "[SubsPlease] %s - %s (%sp)",
                        release.show,
                        release.episode,
                        download.res
                    ),
                    magnet_url = download.magnet,
                    published = date,
                })
            end
        end
    end
    -- The array may be empty. Keys must be exactly 1..n and at most 200 rows
    -- are used by search.
    return rows
end

return { search = search }
