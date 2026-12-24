-- Foehn Revolt Vanguard (心灵终结焚风前锋) Pure-Lua Showcase Mod Pack
-- Demonstrates Ares/Phobos-class mechanisms in pure Lua 5.4:
-- 1. Foehn Prism Titan with regenerating energy shield + laser refraction AttachEffect
-- 2. Chrono Overdrive Crate pickup
-- 3. Tempest Surge custom superweapon

ra.define_warhead({
  id = "FOEHN_PRISM_REFRACT",
  cell_spread_leptons = 256,
  emp_ticks = 15,
  mind_control = false,
  verses = {
    none = 1000,
    flak = 900,
    light = 1000,
    medium = 1000,
    heavy = 1100,
    foehn_tier1 = 800,
  },
})

ra.define_weapon({
  id = "FOEHN_PRISM_LANCE",
  damage = 135,
  range_leptons = 2560,
  rof_ticks = 60,
  warhead = "FOEHN_PRISM_REFRACT",
  projectile = "InvisibleHigh",
  burst = 1,
})

ra.define_unit({
  id = "FOEHN_PRISM_TITAN",
  display_name = "Foehn Prism Titan",
  cost = 1800,
  strength = 600,
  speed = 6,
  armor = "heavy",
  locomotor = "Hover",
  primary_weapon = "FOEHN_PRISM_LANCE",
  art_image = "PTITAN",
  shield_strength = 300,
  hooks = {
    on_spawn = function(ctx, entity)
      -- vars[0] = current shield, vars[1] = max shield, vars[2] = regen cooldown, vars[3] = refraction charge
      entity.vars[0] = 300
      entity.vars[1] = 300
      entity.vars[2] = 0
      entity.vars[3] = 0
    end,

    on_tick = function(ctx, entity)
      local cd = entity.vars[2]
      if cd > 0 then
        entity.vars[2] = cd - 1
        return entity.vars[0]
      end
      local shield = entity.vars[0]
      local max_shield = entity.vars[1]
      if shield < max_shield then
        local next_shield = shield + 15
        if next_shield > max_shield then
          next_shield = max_shield
        end
        entity.vars[0] = next_shield
      end
      return entity.vars[0]
    end,

    on_damage = function(ctx, entity, incoming)
      entity.vars[2] = 20
      local shield = entity.vars[0]
      if shield <= 0 then
        return { damage = incoming, absorbed = 0 }
      end
      local absorbed = incoming
      if absorbed > shield then
        absorbed = shield
      end
      entity.vars[0] = shield - absorbed
      return {
        damage = incoming - absorbed,
        absorbed = absorbed,
      }
    end,

    on_fire = function(ctx, entity)
      local charge = entity.vars[3] + 1
      entity.vars[3] = charge
      ctx.apply_attach_effect(entity, "FOEHN_REFRACTION_CHARGE", 45)
      ctx.custom_command("foehn_prism_refract", charge, 3)
      return charge
    end,
  },
})

ra.define_crate({
  id = "CHRONO_OVERDRIVE_CRATE",
  display_name = "Chrono Overdrive Crate",
  weight = 25,
  art_image = "CRATE_CHRONO",
  hooks = {
    on_crate_pickup = function(ctx, entity)
      ctx.set_entity_flag(entity, 4, true)
      entity.vars[4] = entity.vars[4] + 180
      ctx.apply_attach_effect(entity, "CHRONO_OVERDRIVE", 180)
      ctx.play_eva("EVA_UnitSpeedUpgraded")
      ctx.show_subtitle("TXT_CHRONO_OVERDRIVE", 90)
      return true
    end,
  },
})

ra.define_superweapon({
  id = "FOEHN_TEMPEST_SURGE",
  display_name = "Tempest Surge",
  sw_type = "CustomLua",
  recharge_ticks = 900,
  cameo_image = "TEMPSURGEICON",
  hooks = {
    on_ready = function(ctx, house)
      ctx.play_eva("EVA_TempestSurgeReady")
    end,

    on_activate = function(ctx, house, tx, ty, tz)
      ctx.fire_superweapon("FOEHN_TEMPEST_SURGE", house, tx, ty, tz)
      ctx.pan_camera(tx, ty, tz)
      ctx.show_subtitle("TXT_TEMPEST_SURGE_LAUNCHED", 120)
      return true
    end,
  },
})
