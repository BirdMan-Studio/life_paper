def main(game):
    me = game.me
    game.memory["calls"] = game.memory.get("calls", 0) + 1
    if game.world.capabilities.full_map:
        tile = game.world.get_tile(me.position.x, me.position.y)
        game.log(me.name, tile.terrain, game.memory["calls"])
    else:
        game.log(me.name, game.memory["calls"])
