-- Republic of China (共和国之辉) Pure-Lua Showcase Mod Pack
-- Demonstrates zero-recompilation unit/infantry/building/weapon/warhead DSL:
-- 1. PLA Guard sandbag deploy fortification & 35% damage mitigation
-- 2. Apocalypse-RoC Overlord 3rd-salvo overload charge

ra.define_warhead({
  id = "ROC_AP_OVERLOAD",
  cell_spread_leptons = 192,
  emp_ticks = 0,
  mind_control = false,
  verses = {
    none = 450,
    flak = 500,
    plate = 600,
    light = 900,
    medium = 1000,
    heavy = 1150,
    concrete = 850,
  },
})

ra.define_weapon({
  id = "ROC_PLA_RIFLE",
  damage = 28,
  range_leptons = 1536,
  rof_ticks = 20,
  warhead = "SA",
  projectile = "InvisibleLow",
  burst = 1,
})

ra.define_weapon({
  id = "ROC_APOC_TWIN_120MM",
  damage = 100,
  range_leptons = 2048,
  rof_ticks = 55,
  warhead = "ROC_AP_OVERLOAD",
  projectile = "Cannon",
  burst = 2,
})

ra.define_building({
  id = "ROC_BUNKER_POST",
  display_name = "China Garrison Pillbox",
  cost = 500,
  strength = 600,
  speed = 0,
  armor = "concrete",
  primary_weapon = "ROC_PLA_RIFLE",
  art_image = "NAPOST",
  shield_strength = 0,
})

ra.define_infantry({
  id = "ROC_PLA_GUARD",
  display_name = "PLA Guard (Sandbag Deploy)",
  cost = 150,
  strength = 200,
  speed = 5,
  armor = "flak",
  primary_weapon = "ROC_PLA_RIFLE",
  art_image = "E1",
  hooks = {
    on_spawn = function(ctx, entity)
      ctx.set_entity_flag(entity, 0, false)
      entity.vars[0] = 0
    end,

    on_deploy = function(ctx, entity)
      local deployed = not ctx.get_entity_flag(entity, 0)
      ctx.set_entity_flag(entity, 0, deployed)
      if deployed then
        entity.vars[0] = 35
        ctx.apply_attach_effect(entity, "ROC_SANDBAG_FORTIFY", 900)
        ctx.custom_command("roc_pla_sandbag", 1, entity.x, entity.y)
        ctx.show_subtitle("TXT_ROC_PLA_SANDBAG_DEPLOYED", 60)
      else
        entity.vars[0] = 0
        ctx.custom_command("roc_pla_sandbag", 0, entity.x, entity.y)
      end
      return deployed
    end,

    on_damage = function(ctx, entity, incoming)
      if ctx.get_entity_flag(entity, 0) then
        local mitigation = entity.vars[0]
        local absorbed = math.floor((incoming * mitigation) / 100)
        return {
          damage = incoming - absorbed,
          absorbed = absorbed,
        }
      end
      return {
        damage = incoming,
        absorbed = 0,
      }
    end,
  },
})

ra.define_unit({
  id = "ROC_APOC_OVERLORD",
  display_name = "Apocalypse-RoC Overlord (3rd-Salvo Overload)",
  cost = 1750,
  strength = 850,
  speed = 5,
  armor = "heavy",
  locomotor = "Drive",
  primary_weapon = "ROC_APOC_TWIN_120MM",
  art_image = "APOC",
  hooks = {
    on_spawn = function(ctx, entity)
      entity.vars[1] = 0
      entity.vars[2] = 0
    end,

    on_fire = function(ctx, entity)
      local salvo = entity.vars[1] + 1
      if salvo >= 3 then
        entity.vars[1] = 0
        local overloads = entity.vars[2] + 1
        entity.vars[2] = overloads
        ctx.apply_attach_effect(entity, "ROC_SALVO_OVERLOAD", 45)
        ctx.custom_command("roc_apoc_overload", 160, overloads)
        return 160
      end
      entity.vars[1] = salvo
      return 100
    end,
  },
})
