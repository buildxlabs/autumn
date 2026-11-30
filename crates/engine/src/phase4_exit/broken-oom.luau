return {
    search = function()
        local big = string.rep("x", 64 * 1024 * 1024)
        return { { name = big } }
    end,
}
